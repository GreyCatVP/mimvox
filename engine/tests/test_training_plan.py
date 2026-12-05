import subprocess
from types import SimpleNamespace

from mimvox_engine.training import plan


def test_free_vram_gb_uses_nvidia_smi(monkeypatch):
    calls = []

    def fake_run(cmd, **_kwargs):
        calls.append(cmd)
        return SimpleNamespace(stdout="10240, 12288\n")

    monkeypatch.setattr(plan.shutil, "which", lambda _name: "nvidia-smi")
    monkeypatch.setattr(plan.subprocess, "run", fake_run)

    assert plan.free_vram_gb("/custom/python") == (10.0, 12.0)
    assert len(calls) == 1
    assert calls[0][0] == "nvidia-smi"


def test_free_vram_gb_falls_back_to_torch_when_no_nvidia_smi(monkeypatch):
    calls = []

    def fake_run(cmd, **_kwargs):
        calls.append(cmd)
        return SimpleNamespace(stdout=f"{12 * 2**30} {16 * 2**30}\n")

    monkeypatch.setattr(plan, "_nvidia_vram_gb", lambda: (None, None))
    monkeypatch.setattr(plan.subprocess, "run", fake_run)

    assert plan.free_vram_gb("/applio/python") == (12.0, 16.0)
    assert len(calls) == 1
    assert calls[0][:3] == ["/applio/python", "-I", "-c"]


def test_free_vram_gb_falls_back_when_nvidia_smi_fails(monkeypatch):
    calls = []

    def fake_run(cmd, **_kwargs):
        calls.append(cmd)
        if cmd[0] == "nvidia-smi":
            raise subprocess.CalledProcessError(1, cmd)
        return SimpleNamespace(stdout=f"{14 * 2**30} {16 * 2**30}\n")

    monkeypatch.setattr(plan.shutil, "which", lambda _name: "nvidia-smi")
    monkeypatch.setattr(plan.subprocess, "run", fake_run)

    assert plan.free_vram_gb("/applio/python") == (14.0, 16.0)
    assert len(calls) == 2
    assert calls[0][0] == "nvidia-smi"
    assert calls[1][0] == "/applio/python"


def test_free_vram_gb_returns_none_when_cuda_unavailable(monkeypatch):
    monkeypatch.setattr(plan, "_nvidia_vram_gb", lambda: (None, None))
    monkeypatch.setattr(plan.subprocess, "run", lambda _cmd, **_kw: SimpleNamespace(stdout=""))

    assert plan.free_vram_gb("/applio/python") == (None, None)


def test_pick_batch_size():
    assert plan.pick_batch_size(15.8, 414.0, "cuda") == (8, True)
    assert plan.pick_batch_size(5.0, 414.0, "cuda") == (6, False)
    assert plan.pick_batch_size(None, 414.0, "cuda") == (8, False)
    assert plan.pick_batch_size(15.8, 414.0, "cpu") == (4, False)
