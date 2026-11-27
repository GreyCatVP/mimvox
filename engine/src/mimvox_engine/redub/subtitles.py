from __future__ import annotations

import math
import os
import re
import sys
import unicodedata
from dataclasses import dataclass
from pathlib import Path, PurePath

from . import langs

Line = tuple[float, float, str]

MIN_S = 0.8
LINE_UNITS = 42.0
WIDE_UNITS = 2.6  # a line holds 16 Chinese or Japanese characters, the usual limit for them
MAX_LINES = 2

_SENTENCE = re.compile(r"(?<=[.!?…])\s+|(?<=[。！？])")
_CLAUSE = re.compile(r"(?<=[,;:])\s+|(?<=[，、；：])|\s+(?=[—–]\s)")
_BREAK_AFTER = ".!?…,;:。！？，、；："

_FONTS = {"win32": "Arial", "darwin": "Helvetica Neue"}
_LINUX_FONT = "Noto Sans"
_CJK_FONTS = {
    "zh": ("Microsoft YaHei", "PingFang SC", "Noto Sans CJK SC"),
    "yue": ("Microsoft JhengHei", "PingFang TC", "Noto Sans CJK TC"),
    "ja": ("Yu Gothic", "Hiragino Sans", "Noto Sans CJK JP"),
    "ko": ("Malgun Gothic", "Apple SD Gothic Neo", "Noto Sans CJK KR"),
}


@dataclass(frozen=True)
class Cue:
    start: float
    end: float
    lines: tuple[str, ...]


@dataclass(frozen=True)
class Plan:
    """What the video's subtitles say (``lines``: where each spoken clip lands in the final track) and where the
    ASS file goes."""

    lines: list[Line] | None
    language: str | None
    position: str
    path: Path


def _wide(ch: str) -> bool:
    return unicodedata.east_asian_width(ch) in "WF"


def width(text: str) -> float:
    return sum(WIDE_UNITS if _wide(ch) else 1.0 for ch in text)


def _join(a: str, b: str) -> str:
    if not a:
        return b
    return a + b if _wide(a[-1]) and _wide(b[0]) else f"{a} {b}"


def _even(text: str, limit: float) -> list[str]:
    """Words (or characters, in a script without spaces) shared out over as few even pieces as fit ``limit``."""
    tokens = text.split() if " " in text else list(text)
    n = math.ceil(width(text) / limit)
    target = width(text) / n
    out, cur = [], ""
    for tok in tokens:
        nxt = _join(cur, tok)
        if cur and len(out) < n - 1 and width(nxt) > target and width(nxt) - target > target - width(cur):
            out.append(cur)
            cur = tok
        else:
            cur = nxt
    return [*out, cur] if cur else out


def _groups(text: str, limit: float) -> list[str]:
    """Whole sentences share a cue; a sentence too long for one is split at clauses (then words) and its parts share
    cues only with each other."""
    out: list[str] = []
    whole = False
    for sentence in filter(None, (s.strip() for s in _SENTENCE.split(text))):
        if width(sentence) <= limit:
            if whole and width(_join(out[-1], sentence)) <= limit:
                out[-1] = _join(out[-1], sentence)
            else:
                out.append(sentence)
            whole = True
            continue
        parts: list[str] = []
        for clause in filter(None, (c.strip() for c in _CLAUSE.split(sentence))):
            for piece in [clause] if width(clause) <= limit else _even(clause, limit):
                if parts and width(_join(parts[-1], piece)) <= limit:
                    parts[-1] = _join(parts[-1], piece)
                else:
                    parts.append(piece)
        out.extend(parts)
        whole = False
    return out


def _two_lines(text: str) -> tuple[str, ...]:
    if width(text) <= LINE_UNITS:
        return (text,)
    best: tuple[float, str, str] | None = None
    for i in range(1, len(text)):
        if text[i] == " ":
            left, right = text[:i], text[i + 1 :]
        elif (_wide(text[i - 1]) or _wide(text[i])) and text[i] not in _BREAK_AFTER and text[i - 1] != " ":
            left, right = text[:i], text[i:]
        else:
            continue
        if not left or not right:
            continue
        score = abs(width(left) - width(right)) - (LINE_UNITS / 3 if left[-1] in _BREAK_AFTER else 0.0)
        if max(width(left), width(right)) > LINE_UNITS:
            score += 4 * LINE_UNITS
        if best is None or score < best[0]:
            best = (score, left, right)
    return (text,) if best is None else (best[1], best[2])


def _shares(weights: list[float], total: float, floor: float) -> list[float]:
    """``total`` split by ``weights``, each at least ``floor`` when the total allows it."""
    n = len(weights)
    if total < floor * n:
        floor = 0.0
    fixed: set[int] = set()
    while True:
        free = total - floor * len(fixed)
        wsum = sum(w for i, w in enumerate(weights) if i not in fixed) or 1.0
        out = [floor if i in fixed else free * w / wsum for i, w in enumerate(weights)]
        low = {i for i, d in enumerate(out) if i not in fixed and d < floor}
        if not low:
            return out
        fixed |= low


def cues(lines: list[Line]) -> list[Cue]:
    """Each clip's text in cues of at most two lines, split at sentences, then clauses, then words; the clip's time is
    shared by character count. Cues never overlap and stay at least ``MIN_S`` on screen where the gap after allows."""
    raw: list[tuple[float, float, str]] = []
    for start, end, spoken in sorted(lines, key=lambda ln: ln[0]):
        text = re.sub(r"\s+", " ", spoken).strip()
        if not text or end <= start:
            continue
        groups = _groups(text, LINE_UNITS * MAX_LINES)
        weights = [float(max(len(g.replace(" ", "")), 1)) for g in groups]
        t = start
        for g, d in zip(groups, _shares(weights, end - start, MIN_S)):
            raw.append((t, t + d, g))
            t += d
    out: list[Cue] = []
    for i, (a, b, text) in enumerate(raw):
        nxt = raw[i + 1][0] if i + 1 < len(raw) else math.inf
        start = max(a, out[-1].end if out else 0.0)
        end = min(max(b, start + MIN_S), nxt)
        if end - start >= 0.05:
            out.append(Cue(start, end, _two_lines(text)))
    return out


def font_name(language: str | None, platform: str = sys.platform) -> str:
    """The app's Noto Sans has no CJK, and the engine cannot reach it: system fonts by script and platform, and
    libass takes any glyph a font lacks from another system font."""
    cjk = _CJK_FONTS.get(langs.norm(language))
    if cjk is not None:
        return cjk[0] if platform == "win32" else cjk[1] if platform == "darwin" else cjk[2]
    return _FONTS.get(platform, _LINUX_FONT)


def _time(t: float) -> str:
    cs = max(round(t * 100), 0)
    return f"{cs // 360000}:{cs // 6000 % 60:02d}:{cs // 100 % 60:02d}.{cs % 100:02d}"


def escape(text: str) -> str:
    text = text.replace("\\", "\\\u200b").replace("{", "\\{").replace("}", "\\}")
    return re.sub(r"\s+", " ", text).strip()


def ass(items: list[Cue], width_px: int, height_px: int, position: str = "bottom", language: str | None = None) -> str:
    size = max(round(min(height_px, width_px * 0.65) * 0.055), 12)  # 0.65: a full line still fits a portrait video
    outline = round(size * 0.055, 1)
    shadow = round(size * 0.035, 1)
    margin_v = round(height_px * 0.05)
    margin_h = round(width_px * 0.06)
    style = [
        ("Name", "Default"),
        ("Fontname", font_name(language)),
        ("Fontsize", size),
        ("PrimaryColour", "&H00FFFFFF"),
        ("SecondaryColour", "&H000000FF"),
        ("OutlineColour", "&H00141414"),
        ("BackColour", "&H80000000"),
        ("Bold", 0),
        ("Italic", 0),
        ("Underline", 0),
        ("StrikeOut", 0),
        ("ScaleX", 100),
        ("ScaleY", 100),
        ("Spacing", 0),
        ("Angle", 0),
        ("BorderStyle", 1),
        ("Outline", f"{outline:g}"),
        ("Shadow", f"{shadow:g}"),
        ("Alignment", 8 if position == "top" else 2),
        ("MarginL", margin_h),
        ("MarginR", margin_h),
        ("MarginV", margin_v),
        ("Encoding", 1),
    ]
    head = [
        "[Script Info]",
        "ScriptType: v4.00+",
        f"PlayResX: {width_px}",
        f"PlayResY: {height_px}",
        "WrapStyle: 0",
        "ScaledBorderAndShadow: yes",
        "YCbCr Matrix: None",
        "",
        "[V4+ Styles]",
        "Format: " + ", ".join(k for k, _ in style),
        "Style: " + ",".join(str(v) for _, v in style),
        "",
        "[Events]",
        "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text",
    ]
    events = [
        f"Dialogue: 0,{_time(c.start)},{_time(c.end)},Default,,0,0,0,,{'\\N'.join(escape(ln) for ln in c.lines)}"
        for c in items
    ]
    return "\n".join([*head, *events]) + "\n"


def _srt_time(t: float) -> str:
    ms = max(round(t * 1000), 0)
    return f"{ms // 3600000:02d}:{ms // 60000 % 60:02d}:{ms // 1000 % 60:02d},{ms % 1000:03d}"


def srt(items: list[Cue]) -> str:
    """For MP4 and WebM tracks: ffmpeg keeps an escaped ASS brace escaped in them, while an SRT brace stays a brace."""
    blocks = []
    for k, c in enumerate(items, 1):
        text = "\n".join(re.sub(r"\s+", " ", ln.replace("\\", "\\\u200b")).strip() for ln in c.lines)
        blocks.append(f"{k}\n{_srt_time(c.start)} --> {_srt_time(c.end)}\n{text}\n")
    return "\n".join(blocks)


def write(plan: Plan, items: list[Cue], width_px: int, height_px: int) -> tuple[Path, Path]:
    """(the ASS file, the SRT next to it)."""
    plan.path.parent.mkdir(parents=True, exist_ok=True)
    plan.path.write_text(ass(items, width_px, height_px, plan.position, plan.language), encoding="utf-8")
    other = plan.path.with_suffix(".srt")
    other.write_text(srt(items), encoding="utf-8")
    return plan.path, other


def filter_path(path: str | PurePath, windows: bool = os.name == "nt") -> str:
    """``path`` as a value of a filter option inside a filtergraph: escaped once for the option parser and once for
    the graph parser. Windows paths get forward slashes, so only the drive colon needs escaping."""
    s = str(path).replace("\\", "/") if windows else str(path)
    for ch in "\\':":
        s = s.replace(ch, "\\" + ch)
    for ch in "\\'[],;":
        s = s.replace(ch, "\\" + ch)
    return s
