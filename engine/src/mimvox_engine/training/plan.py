from __future__ import annotations

import shutil
import subprocess
import sys
import wave
from pathlib import Path

# The validated reference run: 300 epochs on 6.4 minutes of speech (about 7200 steps at batch 8).
REF_MINUTES = 6.4
REF_EPOCHS = 300
MIN_EPOCHS = 150
MAX_EPOCHS = 450
MIN_TRAIN_MINUTES = 1.0
_NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)


def recommended_epochs(minutes: float) -> int:
    """Small data has fewer steps per epoch, so it needs more epochs; big data converges in fewer."""
    if minutes <= 0:
        return MAX_EPOCHS
    raw = REF_EPOCHS * (REF_MINUTES / minutes) ** 0.5
    return round(min(MAX_EPOCHS, max(MIN_EPOCHS, raw)) / 10.0) * 10


def wav_seconds(path: Path) -> float:
    """``wave`` cannot read float or 24-bit files: soundfile reads those."""
    try:
        with wave.open(str(path), "rb") as w:
            return w.getnframes() / float(w.getframerate())
    except (wave.Error, EOFError):
        import soundfile as sf

        info = sf.info(str(path))
        return info.frames / float(info.samplerate)


def dataset_parts(dataset_dir: Path) -> list[Path]:
    return sorted(p for p in dataset_dir.glob("part*.wav") if p.is_file())


def _nvidia_vram_gb() -> tuple[float | None, float | None]:
    exe = shutil.which("nvidia-smi")
    if exe is None and sys.platform != "win32":
        for cand in ("/usr/lib/wsl/lib/nvidia-smi", "/usr/bin/nvidia-smi"):
            if Path(cand).exists():
                exe = cand
                break
    if exe is None:
        return None, None
    try:
        out = subprocess.run(
            [exe, "--query-gpu=memory.free,memory.total", "--format=csv,noheader,nounits", "-i", "0"],
            capture_output=True,
            text=True,
            timeout=15,
            stdin=subprocess.DEVNULL,
            creationflags=_NO_WINDOW,
            check=True,
        ).stdout
        free_mib, total_mib = (float(x) for x in out.strip().splitlines()[0].split(","))
        return free_mib / 1024.0, total_mib / 1024.0
    except (OSError, subprocess.SubprocessError, ValueError, IndexError):
        return None, None


# Subprocess so the engine itself does not import torch or hold a GPU context while idle.
def _torch_vram_gb(python: str) -> tuple[float | None, float | None]:
    script = "import torch\nif torch.cuda.is_available():\n    f, t = torch.cuda.mem_get_info()\n    print(f, t)\n"
    try:
        out = subprocess.run(
            [python, "-I", "-c", script],
            capture_output=True,
            text=True,
            timeout=30,
            stdin=subprocess.DEVNULL,
            creationflags=_NO_WINDOW,
            check=True,
        ).stdout
        lines = [line.strip() for line in out.splitlines() if line.strip()]
        if not lines:
            return None, None
        free_b, total_b = (float(x) for x in lines[-1].split())
        return free_b / 2**30, total_b / 2**30
    except (OSError, subprocess.SubprocessError, ValueError, IndexError):
        return None, None


def free_vram_gb(python: str | None = None) -> tuple[float | None, float | None]:
    """(free, total) GiB of GPU 0, from nvidia-smi or torch.cuda.mem_get_info."""
    free_gb, total_gb = _nvidia_vram_gb()
    if free_gb is not None:
        return free_gb, total_gb
    return _torch_vram_gb(python or sys.executable)


# Measured on an RTX 4070 (HiFi-GAN, 40 kHz, fp32): the training process itself needs roughly
# BASE_GB + PER_SAMPLE_GB * batch; the cached dataset needs about CACHE_MB_PER_SEC per second of audio.
BASE_GB = 2.0
PER_SAMPLE_GB = 0.35
CACHE_MB_PER_SEC = 1.3
BATCH_CHOICES = (8, 6, 4, 2)


def pick_batch_size(free_gb: float | None, dataset_seconds: float, backend: str = "cuda") -> tuple[int, bool]:
    """(batch_size, cache_data_in_gpu). Batch 8 is the validated default: a larger one did not train better."""
    if backend != "cuda":
        return 4, False
    if free_gb is None:
        return 8, False
    batch = BATCH_CHOICES[-1]
    for b in BATCH_CHOICES:
        if free_gb >= BASE_GB + PER_SAMPLE_GB * b + 0.8:
            batch = b
            break
    cache_gb = dataset_seconds * CACHE_MB_PER_SEC / 1024.0
    need = BASE_GB + PER_SAMPLE_GB * batch + cache_gb + 1.0
    return batch, free_gb >= need
