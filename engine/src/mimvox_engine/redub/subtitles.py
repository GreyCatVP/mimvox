from __future__ import annotations

import difflib
import math
import os
import re
import sys
import unicodedata
from dataclasses import dataclass
from pathlib import Path, PurePath

from . import langs

Line = tuple[float, float, str]
Words = list[tuple[float, float, str]]

MIN_S = 0.8
LINE_UNITS = 42.0
WIDE_UNITS = 2.6  # a line holds 16 Chinese or Japanese characters, the usual limit for them
MAX_LINES = 2
GAP_S = 1.5  # a pause this long ends a subtitle even inside a sentence
HOLD_S = 0.3  # Whisper ends a word a little early: a cue stays this much longer, unless the next one starts
CLEAR_S = 3.0  # rolling captions stay on screen through a shorter pause, as on YouTube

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
    # When each word starts, for captions that roll up word by word as they are spoken.
    words: tuple[tuple[float, str], ...] = ()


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
            # A piece does not end on a short word ("to", "of", "і"): it goes on with the next piece.
            words = cur.split(" ")
            carry = []
            while " " in text and len(words) > 1 and _short(words[-1]) and width(" ".join([*carry, tok])) < limit:
                carry.insert(0, words.pop())
            out.append(" ".join(words))
            cur = " ".join([*carry, tok])
        else:
            cur = nxt
    return [*out, cur] if cur else out


def _short(word: str) -> bool:
    return len(word) <= 3 and word.isalpha() and word.islower()


def _groups(text: str, limit: float) -> list[str]:
    """A cue per sentence; a longer sentence is split at its clauses (whole clauses may share a cue), and a clause too
    long for a cue into even pieces of words."""
    out: list[str] = []
    for sentence in filter(None, (s.strip() for s in _SENTENCE.split(text))):
        if width(sentence) <= limit:
            out.append(sentence)
            continue
        whole = False
        for clause in filter(None, (c.strip() for c in _CLAUSE.split(sentence))):
            if width(clause) > limit:
                out.extend(_even(clause, limit))
                whole = False
            elif whole and width(_join(out[-1], clause)) <= limit:
                out[-1] = _join(out[-1], clause)
            else:
                out.append(clause)
                whole = True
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


def _token(word: str) -> str:
    return re.sub(r"\W", "", word.lower())


def _word_spans(piece: str, at: int, start: float, end: float, words: Words) -> list[tuple[int, int, float, float]]:
    """The line's words at the times Whisper heard them; a word edited since takes the time of its neighbours."""
    tokens = [(m.start(), m.end(), _token(m.group())) for m in re.finditer(r"\S+", piece)]
    heard = [_token(w) for _, _, w in words]
    match = difflib.SequenceMatcher(None, [t for _, _, t in tokens], heard, autojunk=False)
    spans = [
        (at + tokens[b.a + k][0], at + tokens[b.a + k][1], float(words[b.b + k][0]), float(words[b.b + k][1]))
        for b in match.get_matching_blocks()
        for k in range(b.size)
    ]
    return spans or [(at, at + len(piece), start, end)]


def _runs(lines: list[Line], words: list[Words] | None) -> list[tuple[str, list[tuple[int, int, float, float]]]]:
    """Lines joined into continuous text until a pause of ``GAP_S``: a sentence that a transcript or a dub cut into
    clips is one again. Each run keeps where its characters are: (first, past the last, start, end), per word when
    the line's ``words`` have times, else per line."""
    runs: list[tuple[str, list[tuple[int, int, float, float]]]] = []
    text, spans, last_end = "", [], -math.inf
    for (start, end, spoken), heard in sorted(zip(lines, words or [[]] * len(lines)), key=lambda x: x[0][0]):
        piece = re.sub(r"\s+", " ", spoken).strip()
        if not piece or end <= start:
            continue
        if text and start - last_end >= GAP_S:
            runs.append((text, spans))
            text, spans = "", []
        joined = _join(text, piece)
        at = len(joined) - len(piece)
        spans.extend(_word_spans(piece, at, start, end, heard) if heard else [(at, len(joined), start, end)])
        text, last_end = joined, max(last_end, end)
    if text:
        runs.append((text, spans))
    return runs


def _time_at(spans: list[tuple[int, int, float, float]], k: int) -> float:
    before = spans[0][2]
    for a, b, start, end in spans:
        if k < a:
            return before
        if k < b:
            return start + (end - start) * (k - a) / max(b - a, 1)
        before = end
    return before


def cues(lines: list[Line], words: list[Words] | None = None) -> list[Cue]:
    """Subtitles that each show a whole thought: sentences (short ones share a cue), a long sentence split at its
    commas, then into even words; at most two lines. A cue's time is where its words are in the lines. Cues never
    overlap and stay at least ``MIN_S`` on screen where the gap after allows."""
    raw: list[tuple[float, float, str, tuple[tuple[float, str], ...]]] = []
    for text, spans in _runs(lines, words):
        pos = 0
        for g in _groups(text, LINE_UNITS * MAX_LINES):
            i = text.find(g, pos)
            i = pos if i < 0 else i
            pos = i + len(g)
            said = tuple((_time_at(spans, i + m.start()), m.group()) for m in re.finditer(r"\S+", g))
            raw.append((_time_at(spans, i), _time_at(spans, pos), g, said))
    out: list[Cue] = []
    for i, (a, b, text, said) in enumerate(raw):
        nxt = raw[i + 1][0] if i + 1 < len(raw) else math.inf
        start = max(a, out[-1].end if out else 0.0)
        end = min(max(b + HOLD_S, start + MIN_S), nxt)
        if end - start >= 0.05:
            out.append(Cue(start, end, _two_lines(text), tuple((max(t, start), w) for t, w in said)))
    return out


def rollup(items: list[Cue]) -> list[Cue]:
    """What a burned caption shows, as YouTube rolls captions up: words appear as they are spoken, a full line moves
    up and the one above it leaves, so at most two lines show. A pause under ``CLEAR_S`` keeps the text; a longer one
    clears it."""
    shown: list[Cue] = []
    done: list[str] = []
    cur = ""
    last_end = -math.inf
    for c in items:
        said = c.words or tuple((c.start, w) for w in " ".join(c.lines).split())
        if c.start - last_end > CLEAR_S:
            done, cur = [], ""
        for t, word in said:
            nxt = _join(cur, word)
            if cur and width(nxt) > LINE_UNITS:
                done.append(cur)
                cur = word
            else:
                cur = nxt
            shown.append(Cue(t, c.end, (*done[-1:], cur)))
        last_end = c.end
    out: list[Cue] = []
    for i, s in enumerate(shown):
        nxt = shown[i + 1].start if i + 1 < len(shown) else math.inf
        end = nxt if nxt - s.end <= CLEAR_S else s.end
        if end - s.start >= 0.01:
            out.append(Cue(s.start, end, s.lines))
    return out


def change_times(items: list[Cue]) -> list[float]:
    """Every moment a burned caption changes: a picture made of stills needs a frame there."""
    return sorted({t for c in rollup(items) for t in (c.start, c.end)})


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
    box = round(size * 0.18, 1)
    margin_v = round(height_px * 0.05)
    margin_h = round(width_px * 0.06)
    style = [
        ("Name", "Default"),
        ("Fontname", font_name(language)),
        ("Fontsize", size),
        ("PrimaryColour", "&H00FFFFFF"),
        ("SecondaryColour", "&H000000FF"),
        ("OutlineColour", "&H40000000"),
        ("BackColour", "&H40000000"),
        ("Bold", 0),
        ("Italic", 0),
        ("Underline", 0),
        ("StrikeOut", 0),
        ("ScaleX", 100),
        ("ScaleY", 100),
        ("Spacing", 0),
        ("Angle", 0),
        ("BorderStyle", 3),
        ("Outline", f"{box:g}"),
        ("Shadow", 0),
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
        for c in rollup(items)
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
