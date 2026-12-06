from __future__ import annotations

import math
import os
from pathlib import Path
from typing import Any

import numpy as np
import soundfile as sf

from ..i18n import t
from ..registry import EngineError

FRAME_S = 0.025
HOP_S = 0.010
DB_FLOOR = -100.0


def read_audio(path: str | Path) -> tuple[np.ndarray, int]:
    """Mono float32 samples and the sample rate; a video gives its audio track."""
    from .. import media

    if not isinstance(path, (str, Path)) or not path:
        raise EngineError("bad_request", t("dataset.audio_path_missing"))
    if not Path(path).is_file():
        raise EngineError("not_found", t("dataset.audio_gone"), f"Audio file not found: {path}")
    return media.read_audio(path)


def write_wav(path: str | Path, y: np.ndarray, sr: int) -> None:
    """Atomically write a mono 16-bit PCM WAV."""
    path = Path(path)
    tmp = path.with_name(f"{path.name}.tmp-{os.getpid()}.wav")
    try:
        sf.write(tmp, np.clip(y, -1.0, 1.0), sr, subtype="PCM_16", format="WAV")
        tmp.replace(path)
    finally:
        tmp.unlink(missing_ok=True)


def resample(y: np.ndarray, sr: int, target: int) -> np.ndarray:
    if sr == target:
        return y
    from scipy.signal import resample_poly

    g = math.gcd(sr, target)
    return resample_poly(y, target // g, sr // g).astype(np.float32)


def to_db(x: float | np.ndarray) -> Any:
    return np.maximum(20.0 * np.log10(np.maximum(x, 1e-12)), DB_FLOOR)


FRAME_BLOCK = 8192  # frames per block of frame_db: a float64 running sum of ~80 s of audio, not of the whole file


def frame_db(y: np.ndarray, sr: int) -> np.ndarray:
    """Frame RMS level in dBFS (25 ms frames, 10 ms hop)."""
    n = max(int(sr * FRAME_S), 1)
    hop = max(int(sr * HOP_S), 1)
    if len(y) < n:
        y = np.pad(y, (0, n - len(y)))
    starts = np.arange(0, len(y) - n + 1, hop)
    energy = np.empty(len(starts), dtype=np.float64)
    for i in range(0, len(starts), FRAME_BLOCK):
        st = starts[i : i + FRAME_BLOCK]
        a = int(st[0])
        seg = y[a : int(st[-1]) + n].astype(np.float64)
        c = np.concatenate([[0.0], np.cumsum(seg * seg)])
        energy[i : i + len(st)] = (c[st - a + n] - c[st - a]) / n
    return to_db(np.sqrt(np.maximum(energy, 0.0)))
