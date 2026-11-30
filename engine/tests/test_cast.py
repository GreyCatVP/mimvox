import asyncio
import json
import re
import time

import numpy as np
import pytest
from mimvox_engine import book, cast, narration
from mimvox_engine.cast import Line
from mimvox_engine.registry import EngineError
from test_book import Backend, Ctx, voice

UK = "— Стривайте, Артуре,— мовив він, намагаючись приховати збентеження.— Це трохи забагато для мене."
EN = "“That’s all right,” Arthur answered. “You mustn’t be frightened at us.” He wondered what a “lift” was."


def test_a_dash_line_is_split_into_speech_and_remark():
    assert cast.pieces(UK, "m") == [
        ("Стривайте, Артуре,", "men"),
        ("мовив він, намагаючись приховати збентеження.", "narrator"),
        ("Це трохи забагато для мене.", "men"),
    ]


def test_quoted_speech_is_split_and_a_quoted_word_stays_narration():
    assert cast.pieces(EN, "m") == [
        ("“That’s all right,”", "men"),
        ("Arthur answered.", "narrator"),
        ("“You mustn’t be frightened at us.”", "men"),
        ("He wondered what a “lift” was.", "narrator"),
    ]


def test_a_thought_is_read_by_the_expressive_narrator():
    par = "He took it so quietly that the boy thought: “He understands. He’ll see me through.”"
    assert cast.pieces(par, "e") == [
        ("He took it so quietly that the boy thought:", "narrator"),
        ("“He understands. He’ll see me through.”", "expressive"),
    ]


def test_the_narrator_role_keeps_the_paragraph_whole():
    assert cast.pieces(EN, "n") == [(EN, "narrator")]


def test_parse_cleans_names_the_model_garbles():
    answer = "[1] m Martin Eden_\n[2] m Martin Eden_m\n[3] f Daisy_Buchanan\n"
    assert [ln.name for ln in cast.parse(answer, [1, 2, 3]).values()] == [
        "Martin Eden",
        "Martin Eden",
        "Daisy Buchanan",
    ]


def test_an_empty_segment_does_not_break_the_measurement():
    m = narration.measure(np.zeros(0, dtype=np.float32), 24000, 8)
    assert (m["dur"], m["lufs"], m["f0"]) == (0.0, None, None)


def test_parse_keeps_only_the_numbered_lines_asked_for():
    answer = "[3] m Martin Eden\n[5] f Ruth\n[9] m Someone\n[3] f Again\n"
    assert cast.parse(answer, [3, 5, 7]) == {3: Line("m", "Martin Eden"), 5: Line("f", "Ruth")}


def test_windows_number_every_speech_paragraph_once():
    paras = [("“Hi,” she said. " if i % 3 == 0 else "Narration goes on. ") * 40 for i in range(60)]
    for offset in (0, 1):
        numbered = [i for w in cast.windows(paras, offset) for i in w.numbered]
        assert numbered == [i for i in range(60) if i % 3 == 0]


def test_the_first_person_narrator_reads_his_own_lines():
    lines = {1: Line("m", "Nick"), 2: Line("i", "Nick Carraway"), 3: Line("m", "Tom"), 4: Line("f", "Daisy")}
    got = cast.roles(lines, {"first_person": True, "name": "Nick Carraway"}, {"Tom": "m", "Daisy": "f"})
    assert got == {1: "n", 2: "n", 3: "m", 4: "f"}


def test_a_letter_is_read_by_its_writer_when_the_writer_speaks():
    lines = {1: Line("l", "Irene Adler"), 2: Line("l", "a stranger"), 3: Line("t", "Martin"), 4: Line("x", "song")}
    got = cast.roles(lines, {"first_person": False, "name": ""}, {"Irene": "f"})
    assert got == {1: "f", 2: "e", 3: "e", 4: "n"}


def test_voiced_segments_put_a_short_pause_between_voices():
    segs = narration.voiced_segments(None, UK, Backend().count_tokens, lambda j, par: cast.pieces(par, "m"))
    assert [s[3] for s in segs] == ["men", "narrator", "men"]
    assert [s[2] for s in segs[:2]] == ["voice", "voice"]
    assert segs[-1][2] == "end"


def test_segments_without_a_split_are_unchanged():
    text = "One. Two.\n\nThree."
    assert narration.segments("T", text, Backend().count_tokens) == [
        s[:3] for s in narration.voiced_segments("T", text, Backend().count_tokens)
    ]


def test_the_key_depends_on_the_text_the_language_and_the_mode():
    k = cast.key(["a"], "en", "fast")
    assert k == cast.key(["a"], "en", "fast")
    assert len({k, cast.key(["b"], "en", "fast"), cast.key(["a"], "uk", "fast"), cast.key(["a"], "en", "careful")}) == 4


class FakeServer:
    """Answers like llama-server: every numbered paragraph a man's line, unless it mentions Ruth."""

    def __init__(self, binary, model):
        self.asked = 0

    async def start(self):
        pass

    async def stop(self):
        pass

    async def ask(self, messages, max_tokens, **extra):
        self.asked += 1
        text = messages[-1]["content"]
        schema = (extra.get("response_format") or {}).get("json_schema", {}).get("name")
        if schema == "narrator":
            return json.dumps({"first_person": False, "name": ""})
        if schema == "voices":
            return json.dumps({"narrator": {"gender": "female", "age": "middle-aged", "pitch": "low pitch"}})
        found = re.finditer(r"^\[(\d+)\] (.*)$", text, re.MULTILINE)
        out = [f"[{m.group(1)}] {'f Ruth' if 'Ruth' in m.group(2) else 'm Martin'}" for m in found]
        return "\n".join(out) + "\n"


CHAPTERS = ["Narration.\n\n“Hello,” said Ruth.\n\n“Hi,” he said.", "More.\n\n“Bye,” Martin said."]


@pytest.fixture
def fake_llm(monkeypatch, tmp_path):
    monkeypatch.setattr(cast, "Server", FakeServer)
    monkeypatch.setattr(cast, "installed", lambda root: True)


def test_analyze_finds_the_cast_and_the_roles(fake_llm, tmp_path):
    seen = []
    got = asyncio.run(cast.analyze(tmp_path, CHAPTERS, "en", "fast", seen.append))
    assert got["chapters"][0]["roles"] == {"1": "f", "2": "m"}
    assert got["chapters"][1]["roles"] == {"1": "m"}
    assert [c["name"] for c in got["characters"]] == ["Martin", "Ruth"]
    assert got["lines"] == {"men": 2, "women": 1, "narrator": 0}
    assert got["voices"]["narrator"] == "female, middle-aged, low pitch, american accent"
    assert got["voices"]["men"].startswith("male, ")
    assert seen[-1] == 1.0


def test_careful_sends_a_disagreement_to_the_narrator(fake_llm, tmp_path, monkeypatch):
    real = cast.Reader.window
    passes = []

    async def window(self, paras, w):
        got = await real(self, paras, w)
        passes.append(self.prompt)
        if self.prompt == cast.PROMPTS[1] and 1 in got and "Ruth" in paras[1]:
            got[1] = Line("m", "Martin")
        return got

    monkeypatch.setattr(cast.Reader, "window", window)
    got = asyncio.run(cast.analyze(tmp_path, CHAPTERS, "en", "careful", lambda p: None))
    assert set(passes) == set(cast.PROMPTS)
    assert got["chapters"][0]["roles"] == {"1": "n", "2": "m"}


def test_analyze_without_the_component_is_not_ready(tmp_path):
    with pytest.raises(EngineError) as e:
        asyncio.run(cast.analyze(tmp_path, CHAPTERS, "en", "fast", lambda p: None))
    assert e.value.code == "not_ready"


def test_voices_must_be_men_or_women(monkeypatch):
    monkeypatch.setattr(book.tts, "speech_language", lambda params, key="language": ("en", Backend()))
    s = book._settings({"voice_id": "v", "voices": {"men": "a"}, "cast": "careful"})
    assert s["voices"] == {"men": "a", "women": None}
    assert s["cast"] == "careful"
    assert book._settings({"voice_id": "v"})["cast"] is None
    for bad in ({"children": "a"}, {"men": 3}, ["a"]):
        with pytest.raises(EngineError):
            book._settings({"voice_id": "v", "voices": bad})
    with pytest.raises(EngineError):
        book._settings({"voice_id": "v", "voices": {"men": "a"}, "cast": "slow"})


@pytest.fixture
def data(tmp_path):
    from mimvox_engine import config

    (tmp_path / "tmp").mkdir(parents=True)
    return config.DataDir(tmp_path)


def test_a_book_reads_each_line_in_its_voice(data, monkeypatch):
    monkeypatch.setattr(book, "QUALITY_CHECKS", False)
    settings = {
        "voice_id": "v",
        "language": "en",
        "read_titles": False,
        "output_format": "wav",
        "m4b": False,
        "voices": {"men": "m", "women": None},
        "cast": "fast",
    }
    texts = ["Narration here.\n\n“Hello there, my friend,” said Ruth.\n\n“Hi to you too,” he said."]
    b = book._create(data, "Cast Book", None, None, [{"title": "One", "text": texts[0], "words": 12}], settings)
    found = {"chapters": [{"roles": {"1": "f", "2": "m"}}]}
    book._save_cast(data, book._cast_key(b), found)
    ctx = Ctx()

    async def main():
        job = f"job{time.time_ns()}"
        book._RUNNING[b["id"]] = job
        await book._run(ctx, job, data, b["id"], {"narrator": voice(), "men": voice()})

    asyncio.run(main())
    assert ctx.names("book.done", "book.error") == ["book.done"]
    stats = json.loads((book.book_dir(data, b["id"]) / "stats" / "001.json").read_text(encoding="utf-8"))
    assert [s["voice"] for s in stats["segments"]] == ["narrator", "narrator", "narrator", "men", "narrator"]
