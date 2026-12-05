import errno
import importlib.util
import io
import json
import os
import shutil
import sys
import tarfile
import time
import urllib.error
import zipfile
from pathlib import Path
from types import SimpleNamespace

import pytest

TOOLS = Path(__file__).resolve().parents[2] / "tools" / "setup"
TORCH_CPU = '{"torch": "2.11.0+cpu", "cuda": false, "mps": false, "name": "", "hip": false}'


def _load(name, filename):
    spec = importlib.util.spec_from_file_location(name, TOOLS / filename)
    module = importlib.util.module_from_spec(spec)
    sys.modules[name] = module  # setup.run_move imports move_runtime by this name
    spec.loader.exec_module(module)
    return module


setup = _load("mimvox_setup", "setup.py")
move_runtime = _load("move_runtime", "move_runtime.py")


def make(data_dir, plat="linux", **kw):
    return setup.Setup(root=data_dir.parent / "repo", plat=plat, arch="x86_64", data_dir=data_dir, uv_path="uv", **kw)


def write_runtime(s, backend="cpu", components=("speech",)):
    s.data_dir.mkdir(parents=True, exist_ok=True)
    listed = ", ".join(f'"{c}"' for c in components)
    s.runtime_toml.write_text(
        f"[python]\nengine = {setup.toml_str(s.engine_python())}\n\n[device]\n"
        f'backend = "{backend}"\n\n[setup]\ncomponents = [{listed}]\n',
        encoding="utf-8",
    )


def fake_runtime(s, components=("speech",)):
    """The files a speech-only quick check looks at; the interpreters answer through a stubbed ``Setup.read``."""
    py = s.engine_python()
    if not py.exists():
        py.parent.mkdir(parents=True, exist_ok=True)
        py.write_bytes(b"")
    for name in setup.OMNIVOICE_REQUIRED:
        (s.omnivoice_model / name).parent.mkdir(parents=True, exist_ok=True)
        (s.omnivoice_model / name).write_bytes(b"x")
    s.ffmpeg_dir().mkdir(parents=True, exist_ok=True)
    for name in ("ffmpeg", "ffprobe"):
        (s.ffmpeg_dir() / (name + (".exe" if s.plat == "windows" else ""))).write_bytes(b"x")
    write_runtime(s, components=components)


@pytest.fixture
def nvidia(monkeypatch):
    monkeypatch.setattr(setup.Setup, "_detect_gpu", lambda self: setup.Gpu("cuda", "GeForce GTX 1650", 4.0, "nvidia"))


@pytest.fixture
def interpreters(monkeypatch):
    def read(self, command, cwd=None):
        return TORCH_CPU if "import json, torch" in str(command[-1]) else "1.0\n"

    monkeypatch.setattr(setup.Setup, "read", read)


def test_a_cpu_runtime_stays_on_the_cpu(tmp_path, nvidia, capsys):
    s = make(tmp_path / "data")
    write_runtime(s, "cpu")
    s.detect()
    out = capsys.readouterr().out
    assert s.gpu.backend == "cpu"
    assert "--gpu switches" in out
    assert "No supported GPU" not in out


def test_gpu_flag_leaves_the_cpu(tmp_path, nvidia):
    s = make(tmp_path / "data", force_gpu=True)
    write_runtime(s, "cpu")
    s.detect()
    assert (s.gpu.backend, s.gpu.vendor) == ("cuda", "nvidia")


def test_cpu_flag_without_the_no_gpu_warning(tmp_path, nvidia, capsys):
    s = make(tmp_path / "data", force_cpu=True)
    s.detect()
    assert s.gpu.backend == "cpu"
    assert "No supported GPU" not in capsys.readouterr().out


def test_a_new_install_uses_the_gpu(tmp_path, nvidia):
    s = make(tmp_path / "data")
    s.detect()
    assert s.gpu.backend == "cuda"


def test_cpu_and_gpu_flags_exclude_each_other():
    with pytest.raises(SystemExit):
        setup.parse_args(["--cpu", "--gpu"])


def test_quick_check_of_a_speech_only_runtime(tmp_path, interpreters):
    s = make(tmp_path / "data", components={"speech"})
    fake_runtime(s)
    assert s.quick_check() == []


def test_quick_check_wants_the_translation_model_only_with_translation(tmp_path, interpreters):
    s = make(tmp_path / "data", components={"speech", "translation"})
    fake_runtime(s, ("speech", "translation"))
    problems = s.quick_check()
    assert len(problems) == 1
    assert setup.NLLB_DIR in problems[0]


def test_uv_pythons_go_into_the_runtime(tmp_path, monkeypatch):
    monkeypatch.delenv("UV_PYTHON_INSTALL_DIR", raising=False)
    s = make(tmp_path / "data")
    assert s.env()["UV_PYTHON_INSTALL_DIR"] == str(s.runtime / "python")


class FakeUv:
    """``uv venv`` makes a venv on a Python in <runtime>/python; ``fail`` makes the commands it matches fail."""

    def __init__(self, s):
        self.s, self.calls, self.fail = s, [], lambda argv: False
        self.freeze = {}
        self.python = True

    def run(self, command, cwd=None, extra_env=None):
        argv = [str(part) for part in command]
        self.calls.append(argv)
        if self.fail(argv):
            return 1
        if argv[1:3] == ["python", "find"]:
            return 0 if self.python else 2
        if argv[1:3] == ["python", "install"]:
            self.python = True
        if argv[1:2] == ["venv"]:
            if not self.python and "--offline" in argv:
                return 2  # "No interpreter found for Python 3.14 in managed installations"
            venv = Path(argv[-1])
            venv_python = setup.venv_python(venv, self.s.plat)
            venv_python.parent.mkdir(parents=True, exist_ok=True)
            venv_python.write_bytes(b"")
            version = argv[argv.index("--python") + 1]
            home = self.s.python_dir / f"cpython-{version}-linux-x86_64-gnu" / "bin"
            (venv / "pyvenv.cfg").write_text(f"home = {home}\nversion_info = {version}.0\n", encoding="utf-8")
        return 0

    def read(self, command, cwd=None):
        return self.freeze.get(Path(str(command[command.index("--python") + 1])).parents[1].name, "")

    def venv_calls(self):
        return [argv for argv in self.calls if argv[1:2] == ["venv"]]


@pytest.fixture
def fake_uv(tmp_path, monkeypatch):
    s = make(tmp_path / "data")
    uv = FakeUv(s)
    monkeypatch.setattr(setup.Setup, "run", lambda self, command, cwd=None, extra_env=None, retry="": uv.run(command))
    monkeypatch.setattr(setup.Setup, "quiet", lambda self, command, cwd=None: uv.run(command))
    monkeypatch.setattr(setup.Setup, "read", lambda self, command, cwd=None: uv.read(command))
    s.engine_env()
    uv.calls.clear()
    return s, uv


def old_python(s, tmp_path):
    r"""The engine venv as setup made it before <runtime>/python: from uv's default folder (%APPDATA%\\uv\\python)."""
    home = tmp_path / "Roaming" / "uv" / "python" / "cpython-3.11-windows-x86_64-none"
    (s.engine_venv / "pyvenv.cfg").write_text(f"home = {home}\nversion_info = 3.11\n", encoding="utf-8")
    (s.engine_venv / "old-file").write_bytes(b"")
    return home


def test_which_venvs_are_on_a_python_in_the_runtime(tmp_path, fake_uv):
    s, _uv = fake_uv
    assert s.on_runtime_python(s.engine_venv)
    old_python(s, tmp_path)
    assert not s.on_runtime_python(s.engine_venv)
    assert s.on_runtime_python(tmp_path / "no-venv")


def test_a_ready_venv_in_the_runtime_is_left_alone(fake_uv, capsys):
    s, uv = fake_uv
    s.engine_env()
    assert uv.venv_calls() == []
    assert "Engine environment: ready." in capsys.readouterr().out


def test_a_venv_from_outside_the_runtime_is_made_again_with_its_packages(tmp_path, fake_uv, capsys):
    s, uv = fake_uv
    old_python(s, tmp_path)
    uv.freeze[".venv"] = "torch==2.8.0+cpu\nomnivoice==0.2.1\nipa-uk @ https://example.com/a.zip\nold-thing==1.0\n"
    uv.freeze[".venv.new"] = "torch==2.8.0+cpu\nomnivoice==0.2.1\n"
    s.engine_env()
    (venv_call,) = uv.venv_calls()
    assert {"--offline", "--relocatable", "--managed-python"} <= set(venv_call)
    install = next(argv for argv in uv.calls if argv[1:3] == ["pip", "install"])
    assert "--offline" in install
    files = [Path(install[i + 1]) for i, a in enumerate(install) if a == "-c"]
    assert files[0] == setup.LOCKS / "engine.txt"
    assert files[1].read_text(encoding="utf-8").split() == ["old-thing==1.0"]
    assert s.on_runtime_python(s.engine_venv)
    assert not (s.engine_venv / "old-file").exists()
    assert (s.engine_venv / ".mimvox-setup-ok").is_file()
    assert sorted(p.name for p in s.engine_venv.parent.iterdir()) == [".venv"]
    assert "no longer installed: old-thing==1.0" in capsys.readouterr().out
    uv.calls.clear()
    s.engine_env()
    assert uv.venv_calls() == []


def on_older_python(s, version="3.11"):
    """The engine venv as an earlier version of setup made it: in <runtime>/python, on an older Python."""
    home = s.python_dir / f"cpython-{version}-linux-x86_64-gnu" / "bin"
    (s.engine_venv / "pyvenv.cfg").write_text(f"home = {home}\nversion_info = {version}.15\n", encoding="utf-8")
    (s.engine_venv / ".mimvox-setup-ok").write_text("torch==2.8.0 torchaudio==2.8.0 cpu linux", encoding="utf-8")
    (s.engine_venv / "old-file").write_bytes(b"")


def test_a_venv_on_an_older_python_is_made_again_on_the_new_one(fake_uv, capsys):
    s, uv = fake_uv
    on_older_python(s)
    s.engine_env()
    (venv_call,) = uv.venv_calls()
    assert venv_call[venv_call.index("--python") + 1] == setup.ENGINE_PYTHON
    install = next(argv for argv in uv.calls if argv[1:3] == ["pip", "install"])
    assert [install[i + 1] for i, a in enumerate(install) if a == "-c"] == [str(setup.LOCKS / "engine.txt")]
    assert setup.venv_version(s.engine_venv) == setup.ENGINE_PYTHON
    assert not (s.engine_venv / "old-file").exists()
    assert sorted(p.name for p in s.engine_venv.parent.iterdir()) == [".venv"]
    assert f"on Python 3.11, needs {setup.ENGINE_PYTHON}" in capsys.readouterr().out
    uv.calls.clear()
    s.engine_env()
    assert uv.venv_calls() == []


def test_a_failed_python_upgrade_keeps_the_old_venv(fake_uv):
    s, uv = fake_uv
    on_older_python(s)
    uv.fail = lambda argv: argv[1:3] == ["pip", "install"]
    with pytest.raises(setup.SetupError):
        s.engine_env()
    assert setup.venv_version(s.engine_venv) == "3.11"
    assert (s.engine_venv / "old-file").exists()
    assert sorted(p.name for p in s.engine_venv.parent.iterdir()) == [".venv"]


def test_runtime_toml_names_an_installed_clone_model(tmp_path, monkeypatch):
    monkeypatch.setattr(setup, "location_file", lambda plat: tmp_path / "location.toml")
    s = make(tmp_path / "data")
    s.components = {"speech", "voxcpm", "chatterbox"}
    for py in (s.engine_python(), s.clone_python("voxcpm")):
        py.parent.mkdir(parents=True, exist_ok=True)
        py.write_bytes(b"")
    s.write_runtime_toml()
    text = s.runtime_toml.read_text(encoding="utf-8")
    assert f"voxcpm = {setup.toml_str(s.clone_python('voxcpm'))}" in text
    assert f"voxcpm_model = {setup.toml_str(s.clone_models_dir('voxcpm'))}" in text
    assert "chatterbox" not in text.split("[setup]")[0]
    assert s.component_paths("voxcpm") == [s.runtime / "voxcpm", s.runtime / "models" / "voxcpm"]


def test_a_clone_model_an_older_setup_left_out_is_kept(tmp_path):
    s = make(tmp_path / "data")
    write_runtime(s, components=("speech", "ukrainian"))
    (s.clone_models_dir("chatterbox")).mkdir(parents=True)
    (s.clone_models_dir("chatterbox") / setup.CLONE_STAMP).write_text("x", encoding="utf-8")
    (s.clone_models_dir("voxcpm")).mkdir(parents=True)
    s.resolve_components(setup.parse_args([]))
    assert s.components == {"speech", "ukrainian", "chatterbox"}


def test_pythons_no_environment_uses_are_removed(fake_uv, capsys):
    s, _uv = fake_uv
    running = f"{sys.version_info.major}.{sys.version_info.minor}"
    names = [
        "cpython-3.11.15-linux-x86_64-gnu",
        "cpython-3.11-linux-x86_64-gnu",
        f"cpython-{running}.1-linux-x86_64-gnu",
        f"cpython-{setup.ENGINE_PYTHON}.7-linux-x86_64-gnu",
        ".lock",
    ]
    for name in names:
        if name != "cpython-3.11-linux-x86_64-gnu":
            (s.python_dir / name).mkdir(parents=True, exist_ok=True)
    minor = s.python_dir / "cpython-3.11-linux-x86_64-gnu"
    if os.name == "nt":
        minor.mkdir()
    else:
        minor.symlink_to(s.python_dir / "cpython-3.11.15-linux-x86_64-gnu")
    s.remove_unused_pythons()
    left = {p.name for p in s.python_dir.iterdir()}
    kept = {f"cpython-{running}.1-linux-x86_64-gnu", f"cpython-{setup.ENGINE_PYTHON}.7-linux-x86_64-gnu", ".lock"}
    assert left >= kept
    assert not left & {"cpython-3.11.15-linux-x86_64-gnu", "cpython-3.11-linux-x86_64-gnu"}
    assert "Removing Python 3.11" in capsys.readouterr().out


def test_a_python_a_venv_still_uses_is_kept(fake_uv):
    s, _uv = fake_uv
    on_older_python(s)
    (s.python_dir / "cpython-3.11.15-linux-x86_64-gnu").mkdir(parents=True)
    s.remove_unused_pythons()
    assert (s.python_dir / "cpython-3.11.15-linux-x86_64-gnu").is_dir()


def test_a_rebuild_downloads_what_the_cache_lacks(tmp_path, fake_uv, capsys):
    s, uv = fake_uv
    old_python(s, tmp_path)
    uv.fail = lambda argv: "--offline" in argv and argv[1:3] == ["pip", "install"]
    s.engine_env()
    assert all("--offline" in argv for argv in uv.venv_calls())
    offline = ["--offline" in argv for argv in uv.calls if argv[1:3] == ["pip", "install"]]
    assert offline[0] and not offline[-1]
    assert s.on_runtime_python(s.engine_venv)
    out = capsys.readouterr().out
    assert "not every package is in the cache" in out and "downloading the missing ones" in out
    assert "downloading Python" not in out


def test_a_rebuild_fetches_the_python_first_and_the_packages_from_the_cache(tmp_path, fake_uv, capsys):
    s, uv = fake_uv
    old_python(s, tmp_path)
    uv.python = False
    s.engine_env()
    python_install = [i for i, argv in enumerate(uv.calls) if argv[1:3] == ["python", "install"]]
    assert len(python_install) == 1
    install = uv.calls[python_install[0]]
    assert install[-1] == setup.ENGINE_PYTHON and {"--no-bin", "--no-registry"} <= set(install)
    later = uv.calls[python_install[0] + 1 :]
    assert all("--offline" in argv for argv in later if argv[1:2] == ["venv"] or argv[1:3] == ["pip", "install"])
    assert len(uv.venv_calls()) == 1
    assert s.on_runtime_python(s.engine_venv)
    out = capsys.readouterr().out
    assert f"Engine environment: downloading Python {setup.ENGINE_PYTHON} into {s.python_dir}..." in out
    assert "not every package is in the cache" not in out


def test_without_the_python_the_old_venv_is_kept(tmp_path, fake_uv, capsys):
    s, uv = fake_uv
    home = old_python(s, tmp_path)
    uv.python = False
    uv.fail = lambda argv: argv[1:3] == ["python", "install"]
    s.engine_env()
    assert uv.venv_calls() == [] and setup.venv_home(s.engine_venv) == home
    out = capsys.readouterr().out
    assert "could not be downloaded" in out and "the old environment is kept" in out


def test_a_failed_rebuild_keeps_the_old_venv(tmp_path, fake_uv, capsys):
    s, uv = fake_uv
    home = old_python(s, tmp_path)
    uv.fail = lambda argv: argv[1:3] == ["pip", "install"]
    s.engine_env()
    assert setup.venv_home(s.engine_venv) == home
    assert (s.engine_venv / "old-file").exists()
    assert (s.engine_venv / ".mimvox-setup-ok").is_file()
    assert sorted(p.name for p in s.engine_venv.parent.iterdir()) == [".venv"]
    assert "the old environment is kept" in capsys.readouterr().out


def test_an_interrupted_swap_puts_the_old_venv_back(tmp_path, fake_uv):
    s, _uv = fake_uv
    old_python(s, tmp_path)
    s.engine_venv.rename(s.engine_venv.with_name(".venv.old"))
    s.engine_venv.with_name(".venv.new").mkdir()
    setup.restore_swapped(s.engine_venv)
    assert (s.engine_venv / "old-file").exists()
    assert sorted(p.name for p in s.engine_venv.parent.iterdir()) == [".venv"]


def test_nltk_data_goes_into_the_engine_venv(fake_uv):
    s, uv = fake_uv
    target = s.engine_venv / "nltk_data"
    s.engine_env()
    (download,) = [argv for argv in uv.calls if "download_dir" in " ".join(argv)]
    assert download[download.index("-c") + 2] == str(target)
    assert download[download.index("-c") + 3 :] == [name for _kind, name in setup.NLTK_PACKAGES]
    for kind, name in setup.NLTK_PACKAGES:
        (target / kind).mkdir(parents=True, exist_ok=True)
        (target / kind / f"{name}.zip").write_bytes(b"")
    uv.calls.clear()
    s.engine_env()
    assert not [argv for argv in uv.calls if "download_dir" in " ".join(argv)]


def _link(target, link):
    if os.name == "nt":
        import _winapi

        _winapi.CreateJunction(str(target), str(link))
    else:
        link.symlink_to(target, target_is_directory=True)


def test_move_of_a_speech_only_runtime_with_its_pythons(tmp_path, monkeypatch, interpreters):
    """Uv links a Python's minor version to its patch release with an absolute link, which a rename leaves dangling."""
    monkeypatch.setattr(setup, "location_file", lambda plat: tmp_path / "config" / "location.toml")
    monkeypatch.setattr(move_runtime, "running_processes", lambda old, windows: [])
    monkeypatch.setattr(setup.Setup, "refresh_venv_launchers", lambda self: [])
    old, new = (tmp_path / "old").resolve(), (tmp_path / "new").resolve()
    s = make(old, plat=setup.host_platform(), components={"speech"})
    pythons = s.runtime / "python"
    release = pythons / "cpython-3.11.15"
    (release / "bin").mkdir(parents=True)
    (release / "bin" / "python3.11").write_bytes(b"")
    _link(release, pythons / "cpython-3.11")
    if os.name != "nt":
        s.engine_python().parent.mkdir(parents=True)
        s.engine_python().symlink_to(pythons / "cpython-3.11" / "bin" / "python3.11")
    fake_runtime(s)
    assert setup.run_move(setup.parse_args(["--data-dir", str(old), "--move-to", str(new)])) == 0
    assert not old.exists()
    moved = make(new, plat=setup.host_platform())
    pythons = new / "runtime" / "python"
    assert (pythons / "cpython-3.11").resolve() == pythons / "cpython-3.11.15"
    assert moved.engine_python().resolve().is_relative_to(new)
    assert setup.toml_str(moved.engine_python()) in moved.runtime_toml.read_text(encoding="utf-8")


def test_refresh_venv_launchers_makes_each_venv_again_over_itself(tmp_path, monkeypatch):
    s = make(tmp_path / "data", plat="windows")
    plain, relocatable = s.runtime / "engine" / ".venv", s.runtime / "applio" / ".venv"
    for venv, cfg in ((plain, "version_info = 3.14.7\n"), (relocatable, "version_info = 3.12.9\nrelocatable = true\n")):
        venv.mkdir(parents=True)
        (venv / "pyvenv.cfg").write_text(cfg, encoding="utf-8")
    (s.runtime / "seed-vc" / ".venv").mkdir(parents=True)
    calls = []
    monkeypatch.setattr(
        s, "quiet", lambda argv, cwd=None: calls.append([str(a) for a in argv]) or (1 if "3.12" in argv else 0)
    )
    assert s.refresh_venv_launchers() == [relocatable]
    assert calls == [
        [
            "uv",
            "venv",
            "--python",
            "3.12",
            "--managed-python",
            "--allow-existing",
            "--relocatable",
            "--offline",
            str(relocatable),
        ],
        ["uv", "venv", "--python", "3.14", "--managed-python", "--allow-existing", "--offline", str(plain)],
    ]


def test_an_older_runtime_keeps_its_omnivoice(tmp_path):
    s = make(tmp_path / "data")
    fake_runtime(s, components=("speech", "training"))
    s.resolve_components(setup.parse_args([]))
    assert "omnivoice" in s.components


def test_omnivoice_is_installed_when_no_voice_model_is_chosen(tmp_path):
    s = make(tmp_path / "data")
    s.resolve_components(setup.parse_args(["--components", "speech,training"]))
    assert {"speech", "omnivoice", "training"} <= s.components
    s.resolve_components(setup.parse_args(["--components", "speech,chatterbox"]))
    assert s.components == {"speech", "chatterbox"}


def test_the_last_voice_model_is_not_removed(tmp_path):
    s = make(tmp_path / "data")
    fake_runtime(s, components=("speech", "omnivoice"))
    s.components = {"speech", "omnivoice"}
    assert setup.remove_components(s, "omnivoice") == 1
    assert (s.omnivoice_model / "model.safetensors").is_file()


def test_a_step_reports_progress_from_what_it_writes(tmp_path, monkeypatch, capsys):
    used = [10 * 10**9]
    monkeypatch.setattr(setup, "GUI", True)
    monkeypatch.setattr(setup.shutil, "disk_usage", lambda _path: SimpleNamespace(used=used[0]))
    meter = setup.StepMeter(tmp_path, "omnivoice", 2.0)
    used[0] += 10**9
    time.sleep(1.3)
    used[0] += 5 * 10**9
    time.sleep(1.1)
    assert meter.stop() == pytest.approx(6.0)
    sent = [json.loads(line.removeprefix("@@mimvox ")) for line in capsys.readouterr().out.splitlines()]
    assert sent[0] == {"event": "progress", "id": "omnivoice", "done": 0.5, "gb": 1.0}
    assert sent[-1]["done"] == 0.97


def test_step_sizes_follow_the_device(tmp_path):
    cpu, gpu = make(tmp_path / "a"), make(tmp_path / "b", gpu=setup.Gpu("cuda"))
    assert gpu.step_gb("engine_env") > cpu.step_gb("engine_env")
    assert cpu.step_gb("chatterbox_models") == setup.CLONE_MODELS["chatterbox"]["download_gb"]
    assert cpu.step_gb("runtime_toml") == 0.0


def test_a_step_already_in_place_is_known_before_the_run(tmp_path):
    s = make(tmp_path / "data")
    assert not s.step_present("whisper")
    whisper = s.models_dir / "whisper" / setup.WHISPER_FILE
    whisper.parent.mkdir(parents=True)
    whisper.write_bytes(b"x")
    assert s.step_present("whisper")
    assert not s.step_present("chatterbox_models")
    stamp = s.clone_models_dir("chatterbox") / setup.CLONE_STAMP
    stamp.parent.mkdir(parents=True)
    stamp.write_text("ok")
    assert s.step_present("chatterbox_models")
    assert not s.step_present("runtime_toml")


def test_a_download_still_to_fetch_counts_what_is_missing(tmp_path, monkeypatch):
    listing = [
        {"type": "file", "path": "model.safetensors", "size": 135, "lfs": {"size": 3_000_000}},
        {"type": "file", "path": "config.json", "size": 20},
        {"type": "directory", "path": "sub"},
    ]

    class Response:
        def __enter__(self):
            return self

        def __exit__(self, *_):
            return False

        def read(self, *_):
            return json.dumps(listing).encode()

    monkeypatch.setattr(setup.urllib.request, "urlopen", lambda *_a, **_k: Response())
    assert setup.hf_bytes("a/b", tmp_path) == 3_000_020
    (tmp_path / "config.json").write_text("x" * 20)
    assert setup.hf_bytes("a/b", tmp_path) == 3_000_000
    assert setup.hf_bytes("a/b", tmp_path, ("config.json",)) == 0


def test_character_voices_take_the_gemma_file_sing_left(tmp_path, monkeypatch):
    s = make(tmp_path / "data")
    old = s.models_dir / setup.CAST_OLD_DIR / setup.CAST_FILE
    old.parent.mkdir(parents=True)
    old.write_bytes(b"gemma")
    monkeypatch.setattr(setup, "CAST_SIZE", 5)
    monkeypatch.setattr(setup, "CAST_SHA256", setup.sha256_of(old))
    monkeypatch.setattr(setup, "fetch_checked", lambda *a: pytest.fail("downloaded again"))
    s.cast_model()
    assert (s.models_dir / setup.CAST_DIR / setup.CAST_FILE).read_bytes() == b"gemma"
    assert not old.parent.exists()


@pytest.mark.parametrize(
    ("plat", "name", "top"),
    [("windows", "llama-win.zip", ""), ("linux", "llama-linux.tar.gz", "llama-b1/")],
)
def test_the_character_voices_runtime_installs_on_a_fresh_runtime(tmp_path, monkeypatch, plat, name, top):
    exe = "llama-server.exe" if plat == "windows" else "llama-server"
    built = tmp_path / name
    if name.endswith(".zip"):
        with zipfile.ZipFile(built, "w") as z:
            z.writestr(f"{top}{exe}", b"server")
    else:
        with tarfile.open(built, "w:gz") as tar:
            info = tarfile.TarInfo(f"{top}{exe}")
            info.size = 6
            tar.addfile(info, io.BytesIO(b"server"))
    s = setup.Setup(root=tmp_path / "root", plat=plat, arch="x64", data_dir=tmp_path / "data", uv_path="uv")
    monkeypatch.setattr(setup.Setup, "llama_build", lambda self: (name, "sha"))
    monkeypatch.setattr(setup, "url_bytes", lambda url: 6)
    monkeypatch.setattr(setup, "expect_download", lambda size: None)
    monkeypatch.setattr(setup, "fetch_checked", lambda url, dest, sha, label: shutil.copy(built, dest))
    s.cast_runtime()
    assert (s.llama_dir / exe).read_bytes() == b"server"
    assert s.has_llama()
    assert not (s.temp_dir() / "llama-unpack").exists()


def test_llama_build_follows_the_gpu(tmp_path, nvidia):
    s = make(tmp_path / "a")
    s.detect()
    assert "cuda" in s.llama_build()[0]
    assert (
        "macos-arm64"
        in setup.Setup(root=tmp_path, plat="macos", arch="arm64", data_dir=tmp_path / "b", uv_path="uv").llama_build()[
            0
        ]
    )


def test_character_voices_are_left_out_on_a_small_gpu(tmp_path, nvidia, capsys):
    s = make(tmp_path / "data")
    s.detect()
    s.resolve_components(setup.parse_args([]))
    assert "cast" not in s.components
    assert "Character voices left out" in capsys.readouterr().out


def test_rmtree_skips_a_missing_path_and_leaves_a_links_target(tmp_path):
    setup._rmtree(tmp_path / "never-made")
    target = tmp_path / "models-on-another-drive"
    (target / "omnivoice").mkdir(parents=True)
    (target / "omnivoice" / "model.safetensors").write_bytes(b"w")
    link = tmp_path / "runtime" / "models"
    link.parent.mkdir()
    link.symlink_to(target, target_is_directory=True)
    setup._rmtree(link)
    assert not link.exists() and not link.is_symlink()
    assert (target / "omnivoice" / "model.safetensors").read_bytes() == b"w"
    assert (target.stat().st_mode & 0o777) != 0o700 or os.name == "nt"
    setup._rmtree(target)
    assert not target.exists()


@pytest.fixture
def run_steps(tmp_path, monkeypatch):
    """``main`` with every step stubbed: the engine step makes its interpreter, the steps named fail."""
    monkeypatch.setattr(setup, "location_file", lambda plat: tmp_path / "config" / "location.toml")
    monkeypatch.setattr(setup, "GUI", True)
    s = make(tmp_path / "data")
    s.gpu = setup.Gpu("cuda", "GeForce RTX 4070", 12.0, "nvidia")  # runs every part: these tests are about failures
    monkeypatch.setattr(setup, "build_setup", lambda args: s)
    monkeypatch.setattr(setup.Setup, "detect", lambda self: None)
    monkeypatch.setattr(setup.Setup, "confirm", lambda self: None)
    monkeypatch.setattr(setup.StepMeter, "stop", lambda self: 0.0)
    monkeypatch.setattr(setup.Setup, "remove_unused_pythons", lambda self: None)

    def run(components, failing):
        def step(name):
            def go(self, *args):
                if name in failing:
                    raise setup.SetupError(f"{name} broke")
                if name == "engine_env":
                    self.engine_python().parent.mkdir(parents=True, exist_ok=True)
                    self.engine_python().write_bytes(b"")
                if name == "clone_env":
                    self.clone_python(args[0]).parent.mkdir(parents=True, exist_ok=True)
                    self.clone_python(args[0]).write_bytes(b"")

            return go

        for name in (
            "toolchains",
            "engine_env",
            "omnivoice_models",
            "whisper_model",
            "cast_runtime",
            "cast_model",
            "holos_env",
            "holos_models_step",
            "clone_env",
            "clone_models_step",
        ):
            monkeypatch.setattr(setup.Setup, name, step(name))
        return setup.main(["--gui", "--components", components])

    return s, run


def done_event(out):
    return next(json.loads(line[9:]) for line in out.splitlines() if line.startswith("@@mimvox ") and '"done"' in line)


def test_a_failed_optional_part_leaves_it_out_of_runtime_toml(run_steps, capsys):
    s, run = run_steps
    assert run("omnivoice,cast,ukrainian", {"cast_runtime"}) == 1
    done = done_event(capsys.readouterr().out)
    assert done == {
        "event": "done",
        "ok": True,
        "missing": [{"id": "cast", "kind": "other", "message": "cast_runtime broke"}],
    }
    text = s.runtime_toml.read_text(encoding="utf-8")
    assert 'components = ["speech", "omnivoice", "ukrainian"]' in text


def test_a_failed_speech_model_is_optional_while_another_installs(run_steps, capsys):
    s, run = run_steps
    run("omnivoice,voxcpm", {"omnivoice_models"})
    assert done_event(capsys.readouterr().out)["missing"] == [
        {"id": "omnivoice", "kind": "other", "message": "omnivoice_models broke"}
    ]
    text = s.runtime_toml.read_text(encoding="utf-8")
    assert 'components = ["speech", "voxcpm"]' in text
    assert "omnivoice_model" not in text


@pytest.mark.parametrize(
    ("components", "failing"),
    [
        ("omnivoice,cast", {"whisper_model"}),
        ("omnivoice,cast", {"engine_env"}),
        ("omnivoice,voxcpm", {"omnivoice_models", "clone_env"}),
    ],
)
def test_a_failed_core_part_fails_setup_without_runtime_toml(run_steps, capsys, components, failing):
    s, run = run_steps
    assert run(components, failing) == 1
    done = done_event(capsys.readouterr().out)
    assert done["ok"] is False
    assert "missing" not in done
    assert not s.runtime_toml.exists()


def _wrapped(cause):
    try:
        raise setup.SetupError("Downloading x failed; run setup again to resume.") from cause
    except setup.SetupError as error:
        return error


@pytest.mark.parametrize(
    ("error", "kind"),
    [
        (_wrapped(urllib.error.HTTPError("u", 503, "Service Unavailable", None, None)), "server"),
        (_wrapped(urllib.error.HTTPError("u", 404, "Not Found", None, None)), "other"),
        (_wrapped(urllib.error.URLError(TimeoutError("timed out"))), "server"),
        (_wrapped(ConnectionResetError()), "server"),
        (OSError(errno.ENOSPC, "No space left on device"), "disk"),
        (PermissionError(errno.EACCES, "Permission denied"), "busy"),
        (setup.SetupError("The OmniVoice download finished but files are missing.", kind="incomplete"), "incomplete"),
        (setup.SetupError("uv pip install failed (exit 1)."), "other"),
    ],
)
def test_a_failed_step_is_told_in_plain_words(error, kind):
    assert setup.failure_kind(error, free_gb=100.0) == kind


def test_a_full_disk_is_told_whatever_failed():
    assert setup.failure_kind(setup.SetupError("uv pip install failed (exit 1)."), free_gb=0.2) == "disk"


def test_too_little_space_before_the_steps_tells_the_app_why(tmp_path, monkeypatch, capsys):
    monkeypatch.setattr(setup, "GUI", True)
    s = make(tmp_path / "data")
    s.gpu = setup.Gpu("cuda", "GeForce RTX 4070", 12.0, "nvidia")  # runs every part: these tests are about failures
    monkeypatch.setattr(setup, "build_setup", lambda args: s)
    monkeypatch.setattr(setup.Setup, "detect", lambda self: None)
    monkeypatch.setattr(setup.Setup, "free_gb", lambda self: 3.0)
    with pytest.raises(SystemExit):
        setup.main(["--gui", "--components", "omnivoice"])
    out = capsys.readouterr().out
    assert '@@mimvox {"event": "stopped", "kind": "disk"}' in out
    assert not s.runtime_toml.exists()


def test_a_first_install_from_the_app_leaves_out_what_this_computer_cannot_run(tmp_path, nvidia, monkeypatch):
    monkeypatch.setattr(setup, "GUI", True)
    monkeypatch.setattr(setup.Setup, "ram_gb", lambda self: 8.0)
    s = make(tmp_path / "a")
    s.detect()
    s.resolve_components(setup.parse_args(["--components", ",".join(setup.COMPONENTS)]))
    assert "omnivoice" not in s.components and "cast" not in s.components
    assert "chatterbox" in s.components
    assert {k: v[1] for k, v in s.left_out.items()} == {
        "omnivoice": "hardware",
        "voxcpm": "hardware",
        "cast": "hardware",
    }

    monkeypatch.setattr(setup.Setup, "ram_gb", lambda self: 16.0)
    s = make(tmp_path / "b")
    s.detect()
    s.resolve_components(setup.parse_args(["--components", ",".join(setup.COMPONENTS)]))
    assert "omnivoice" in s.components and set(s.left_out) == {"cast"}

    monkeypatch.setattr(setup, "GUI", False)
    monkeypatch.setattr(setup.Setup, "ram_gb", lambda self: 8.0)
    s = make(tmp_path / "c")
    s.detect()
    s.resolve_components(setup.parse_args(["--components", "speech,omnivoice,cast"]))
    assert {"omnivoice", "cast"} <= s.components and s.left_out == {}


def test_parts_left_out_for_this_computer_are_reported_and_setup_succeeds(run_steps, capsys, monkeypatch):
    s, run = run_steps
    s.gpu = setup.Gpu("cuda", "GeForce GTX 1650", 4.0, "nvidia")
    monkeypatch.setattr(setup.Setup, "ram_gb", lambda self: 8.0)
    assert run("omnivoice,chatterbox,cast", set()) == 0
    done = done_event(capsys.readouterr().out)
    assert done["ok"] is True
    assert sorted((m["id"], m["kind"]) for m in done["missing"]) == [("cast", "hardware"), ("omnivoice", "hardware")]
    assert 'components = ["speech", "chatterbox"]' in s.runtime_toml.read_text(encoding="utf-8")


def test_a_running_engine_under_a_cyrillic_path_is_found_on_windows(monkeypatch):
    old = Path("C:/Users/Андрій/AppData/Local/mimvox")
    exe = str(old / "runtime" / "engine" / ".venv" / "Scripts" / "python.exe")
    seen = {}

    def run(args, **kwargs):
        seen.update(kwargs)
        script = args[-1]
        assert script.startswith("[Console]::OutputEncoding = [Text.UTF8Encoding]::new();")
        return move_runtime.subprocess.CompletedProcess(args, 0, stdout=f"4242\t{exe}\tpython -m mimvox_engine serve\n")

    monkeypatch.setattr(move_runtime.subprocess, "run", run)
    found = move_runtime.running_processes(old, windows=True)
    assert seen["encoding"] == "utf-8" and seen["errors"] == "replace"
    assert found and found[0].startswith("pid 4242")
