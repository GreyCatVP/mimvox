import asyncio
import sys
from types import SimpleNamespace

import pytest
from mimvox_engine import cast, memguard, registry, workerproc
from mimvox_engine.training import handlers
from mimvox_engine.workerproc import WorkerClient, WorkerError

FAKE = """
import json, os, sys
mode = sys.argv[1]
print(json.dumps({"event": "ready"}), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    if req["op"] in ("quit", "release"):
        print(json.dumps({"id": req["id"], "ok": True, "result": {}}), flush=True)
        if req["op"] == "quit":
            break
        continue
    if mode == "die":
        os._exit(137)
    print(json.dumps({"id": req["id"], "ok": False, "code": "no_vram", "error": "CUDA out of memory"}), flush=True)
"""


def _client(mode: str) -> WorkerClient:
    return WorkerClient("chatterbox", [sys.executable, "-c", FAKE, mode], {}, start_timeout=30.0)


def test_a_worker_stopped_for_want_of_ram_says_so_and_is_not_restarted_again(monkeypatch):
    monkeypatch.setattr(memguard, "ran_out", lambda since, code: True)
    monkeypatch.setattr(memguard, "cap_gb", lambda: 6.0)

    async def main():
        client = _client("die")
        try:
            with pytest.raises(WorkerError) as info:
                await client.call("synth", {})
            return info.value, client.alive()
        finally:
            await client.close()

    err, alive = asyncio.run(main())
    assert err.code == "no_memory" and not alive
    assert err.message == (
        "Chatterbox cannot run now: there is not enough free RAM for it (Mimvox could use 6.0 GB). Close other "
        "programs, or pick another model."
    )


def test_a_worker_short_of_graphics_memory_is_unloaded_and_names_the_numbers(monkeypatch):
    monkeypatch.setattr(workerproc, "gpu_memory", lambda: (1.5, 4.0))
    monkeypatch.setattr(workerproc, "GPU_FIGURES", True)

    async def main():
        client = _client("no_vram")
        try:
            with pytest.raises(WorkerError) as info:
                await client.call("synth", {})
            return info.value, client.alive()
        finally:
            await client.close()

    err, alive = asyncio.run(main())
    assert err.code == "no_vram" and not alive
    assert "Chatterbox cannot run now" in err.message and "(1.5 of the card's 4.0 GB were free)" in err.message
    assert err.engine_error("x").code == "no_memory"


def test_a_crash_that_was_not_for_memory_is_still_retried_once(monkeypatch):
    monkeypatch.setattr(memguard, "ran_out", lambda since, code: False)

    async def main():
        client = _client("die")
        try:
            with pytest.raises(workerproc.WorkerDied) as info:
                await client.call("synth", {})
            return info.value
        finally:
            await client.close()

    assert not asyncio.run(main()).memory


def test_an_out_of_memory_cause_anywhere_in_the_chain_reaches_the_person():
    wrapped = RuntimeError("rvc failed")
    wrapped.__cause__ = WorkerError("no_vram", "Voice matching (RVC) cannot run now.")
    assert registry.failure(wrapped, "x") == {"code": "no_memory", "message": "Voice matching (RVC) cannot run now."}


@pytest.mark.skipif(not sys.platform.startswith("linux"), reason="a cgroup and SIGKILL")
def test_linux_counts_only_a_kill_the_cgroup_recorded(monkeypatch):
    monkeypatch.setitem(memguard._job, "cgroup", "/nonexistent")
    kills = [3]
    monkeypatch.setattr(memguard, "_oom_kills", lambda: kills[0])
    assert not memguard.ran_out(3, -9)
    kills[0] = 4
    assert memguard.ran_out(3, -9)
    assert not memguard.ran_out(3, 1)


def test_windows_counts_a_crash_at_the_job_cap(monkeypatch):
    monkeypatch.setattr(memguard, "sys", SimpleNamespace(platform="win32"))
    monkeypatch.setitem(memguard._job, "limit", 10 * 2**30)
    monkeypatch.setattr(memguard, "peak_gb", lambda: 9.9)
    assert memguard.ran_out(int(9.9 * 2**30), 3221225477)
    assert memguard.ran_out(5 * 2**30, 1)
    monkeypatch.setattr(memguard, "peak_gb", lambda: 6.0)
    assert not memguard.ran_out(0, 3221225477)


def test_no_systemd_run_leaves_the_engine_as_it_is(monkeypatch):
    monkeypatch.delenv(memguard.SCOPED, raising=False)
    monkeypatch.setattr(memguard.shutil, "which", lambda name: None)
    memguard.enter_scope()


def test_the_language_model_short_of_graphics_memory_is_recognised():
    line = "common_init_: failed to create context with model 'gemma-4-12b-it-Q4_K_M.gguf'"
    assert cast.NO_ROOM.search(line)
    assert not cast.NO_ROOM.search("main: server is listening on http://127.0.0.1:8080")


def test_training_short_of_graphics_memory_says_so(monkeypatch):
    monkeypatch.setattr(memguard, "ran_out", lambda since, code: False)
    monkeypatch.setattr(workerproc, "gpu_memory", lambda: (None, None))
    failed = SimpleNamespace(code=1, tail=["torch.OutOfMemoryError: CUDA out of memory. Tried to allocate 20.00 MiB."])
    code, message = handlers._explain(failed)
    assert code == "no_memory"
    assert message.startswith("Voice training cannot run now: the graphics card does not have enough free memory")


def test_auto_tries_the_other_models_after_one_ran_out_of_memory(monkeypatch):
    from mimvox_engine import backends, tts
    from mimvox_engine.backends import clone

    for b in (clone.VOXCPM, clone.CHATTERBOX):
        monkeypatch.setattr(b, "available", lambda: True)
        monkeypatch.setattr(b, "status", lambda: "idle")
    monkeypatch.setattr(backends, "all_backends", lambda: [clone.VOXCPM, clone.CHATTERBOX])
    monkeypatch.setattr(clone.VOXCPM, "ran_short", True)
    assert backends.for_language("en") is clone.CHATTERBOX
    monkeypatch.setattr(clone.CHATTERBOX, "ran_short", True)
    assert backends.for_language("en") is clone.VOXCPM
    assert tts.named_model("voxcpm", "en") is clone.VOXCPM and not clone.VOXCPM.ran_short
    assert backends.for_language("en") is clone.VOXCPM
