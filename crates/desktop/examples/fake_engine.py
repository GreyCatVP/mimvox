"""Fake engine that speaks contract/engine-protocol.md, for testing the Rust client without the ML stack.

Run by the client as `python -m mimvox_engine serve --runtime X --data-dir Y` with
PYTHONPATH=examples/fake_engine_src (the shim package forwards here). tts.generate "speaks" by writing
sine-tone WAV chunks (one per sentence) and emitting tts.chunk / tts.done.
"""

import json
import math
import os
import re
import shutil
import struct
import sys
import threading
import time
import wave
from pathlib import Path

OUT_LOCK = threading.Lock()
CANCELLED = set()
JOB_COUNTER = [0]
DESIGN_CANCEL = threading.Event()
BOOKS = {}
VOICES = [
    {
        "id": "fake-voice",
        "name": "Fake voice",
        "created": "2026-01-01T00:00:00Z",
        "preset": "standard",
        "dataset_minutes": 6.4,
        "parts": 5,
        "trained": True,
        "trained_epochs": 300,
    }
]


def send(obj):
    with OUT_LOCK:
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()


def log(msg):
    sys.stderr.write(f"[fake-engine] {msg}\n")
    sys.stderr.flush()


def hello():
    return {
        "version": "0.1.0-fake",
        "device": {"backend": "cpu", "name": "Fake CPU", "vram_gb": 0.0},
        "models": {"tts": "ready", "rvc": "ready"},
    }


def write_tone(path, seconds, freq, rate=24000):
    n = int(seconds * rate)
    with wave.open(str(path), "wb") as w:
        w.setnchannels(1)
        w.setsampwidth(2)
        w.setframerate(rate)
        frames = bytearray()
        for i in range(n):
            fade = min(1.0, i / 400, (n - i) / 400)
            frames += struct.pack("<h", int(9000 * fade * math.sin(2 * math.pi * freq * i / rate)))
        w.writeframes(bytes(frames))


def tts_job(data_dir, job, params):
    text = params["text"].strip()
    segments = [s.strip() for s in text.replace("!", ".").replace("?", ".").split(".") if s.strip()] or [text]
    tmp = data_dir / "tmp"
    tmp.mkdir(parents=True, exist_ok=True)
    started = time.time()
    total = 0.0
    failure = os.environ.get("MIMVOX_FAKE_TTS_ERROR")
    if failure:
        send({"event": "tts.error", "job": job, "data": {"code": failure, "message": f"fake {failure}"}})
        return
    for i, seg in enumerate(segments):
        time.sleep(0.4)  # pretend to synthesise
        if job in CANCELLED:
            send({"event": "tts.error", "job": job, "data": {"code": "cancelled", "message": "cancelled"}})
            return
        dur = max(0.6, min(3.0, len(seg) * 0.06))
        path = tmp / f"{job}_{i}.wav"
        write_tone(path, dur, 330 + 60 * i)
        total += dur
        send({"event": "tts.chunk", "job": job, "data": {"index": i, "path": str(path.absolute()), "duration_s": dur}})
    out = data_dir / "outputs"
    out.mkdir(parents=True, exist_ok=True)
    final = out / f"{job}.wav"
    write_tone(final, total, 330, rate=44100)
    send(
        {
            "event": "tts.done",
            "job": job,
            "data": {
                "path": str(final.absolute()),
                "path_play": str(final.absolute()),
                "duration_s": total,
                "elapsed_s": time.time() - started,
            },
        }
    )


def import_voice(params):
    """Like the engine's, without audio work: a model file that is not a zip is refused as not a voice model."""
    for key in ("rvc_model", "rvc_index", "reference_path"):
        if params.get(key) and not Path(params[key]).is_file():
            raise KeyError(f"{key}: file not found: {params[key]}")
    if not params.get("reference_path"):
        raise ValueError("give a 'reference_path'")
    model = params.get("rvc_model")
    if model:
        with Path(model).open("rb") as f:
            if f.read(2) != b"PK":
                raise BadRequest(
                    "The model file is not a .pth model. If it came in a .zip, unpack it and choose the .pth inside."
                )
    epochs = re.search(r"_(\d+)e(?:_|\.)", Path(model or "").name)
    v = {
        "id": f"v{len(VOICES) + 1}",
        "name": params["name"],
        "created": "now",
        "preset": None,
        "language": params.get("language") or "en",
        "dataset_minutes": 0.0,
        "parts": 0,
        "trained": bool(model),
        "trained_epochs": int(epochs.group(1)) if epochs else None,
    }
    VOICES.append(v)
    return v


class BadRequest(Exception):
    pass


def design_takes(data_dir):
    root = data_dir / "design"
    takes = sorted((p for p in root.iterdir() if (p / "take.json").is_file()), reverse=True) if root.is_dir() else []
    return [json.loads((p / "take.json").read_text()) for p in takes]


def design_job(data_dir, rid, params):
    """voices.design answers when the take is made; text with "slow" in it waits for voices.design_cancel."""
    DESIGN_CANCEL.clear()
    if "slow" in params["text"] and DESIGN_CANCEL.wait(20):
        (data_dir / "design-cancelled").write_text("1")
        send({"id": rid, "error": {"code": "cancelled", "message": "Design was cancelled"}})
        return
    take_id = time.strftime("%Y%m%d-%H%M%S-") + str(time.time_ns())
    folder = data_dir / "design" / take_id
    folder.mkdir(parents=True)
    write_tone(folder / "voice.wav", 0.5, 330)
    take = {
        "id": take_id,
        "path": str((folder / "voice.wav").absolute()),
        "reference": str((folder / "voice.wav").absolute()),
        "duration_s": 0.5,
        "model": params.get("model") or "omnivoice",
        "language": params["language"],
        "description": params.get("description") or "",
        "text": params["text"],
        "exact_stress": False,
        "clear": True,
        "when": "2026-01-01 00:00:00",
    }
    (folder / "take.json").write_text(json.dumps(take))
    send({"id": rid, "result": take})


def next_job():
    JOB_COUNTER[0] += 1
    return f"job{JOB_COUNTER[0]}"


def import_text(path):
    lines = Path(path).read_text(encoding="utf-8").splitlines()
    chapters, title = [], None
    for line in lines:
        if line.startswith("Chapter "):
            chapters.append({"title": line.strip(), "text": ""})
        elif chapters:
            chapters[-1]["text"] = (chapters[-1]["text"] + "\n" + line).strip()
        elif line.strip() and title is None:
            title = line.strip()
    for c in chapters:
        c["words"] = len(c["text"].split())
    return {
        "path": path,
        "name": Path(path).name,
        "format": "txt",
        "title": title,
        "language": "en",
        "words": sum(c["words"] for c in chapters),
        "chapters": chapters,
        "parts": None,
        "warnings": [],
        "meta": {"authors": [], "description": None, "language_tag": None, "date": None, "cover": None},
    }


def book_summary(book):
    done = sum(1 for c in book["chapters"] if c.get("done"))
    return {
        "id": book["id"],
        "title": book["title"],
        "status": book["status"],
        "job": book.get("job"),
        "chapters": len(book["chapters"]),
        "chapters_done": done,
        "percent": 100.0 * done / len(book["chapters"]),
    }


def book_job(book, job):
    n = len(book["chapters"])
    for k, chapter in enumerate(book["chapters"]):
        if chapter.get("done"):
            continue
        time.sleep(0.4)  # pretend to read the chapter
        if book.get("pause"):
            book["status"], book["pause"] = "paused", False
            send({"event": "book.paused", "job": job, "data": book_summary(book)})
            return
        chapter["done"] = True
        summary = book_summary(book)
        send(
            {
                "event": "book.progress",
                "job": job,
                "data": {"id": book["id"], "chapter": k, "chapters": n, "percent": summary["percent"]},
            }
        )
        send({"event": "book.chapter", "job": job, "data": {"id": book["id"], "index": k, "title": chapter["title"]}})
    book["status"] = "done"
    send({"event": "book.done", "job": job, "data": {"id": book["id"], "folder": book["folder"], "chapters": n}})


def start_book(data_dir, book):
    job = next_job()
    book["status"], book["job"] = "running", job
    threading.Thread(target=book_job, args=(book, job), daemon=True).start()
    return {"id": book["id"], "job": job, "folder": book["folder"], "chapters": len(book["chapters"])}


def handle(data_dir, req):
    rid, method, params = req.get("id"), req.get("method"), req.get("params") or {}
    try:
        if method == "hello":
            result = hello()
        elif method == "voices.list":
            result = {"voices": VOICES}
        elif method == "voices.create":
            v = {
                "id": f"v{len(VOICES) + 1}",
                "name": params["name"],
                "created": "now",
                "preset": None,
                "dataset_minutes": 0.0,
                "parts": 0,
                "trained": False,
                "trained_epochs": None,
            }
            VOICES.append(v)
            result = {"voice": v}
        elif method == "voices.import":
            result = {"voice": import_voice(params)}
        elif method == "presets.list":
            result = {
                "presets": [
                    {
                        "id": "quick",
                        "title": "Quick",
                        "description": "1 minute",
                        "target_minutes": 1,
                        "trains_rvc": False,
                        "parts": [{"index": 1, "title": "Part 1", "text": "Hello there.", "est_seconds": 5}],
                    }
                ]
            }
        elif method == "text.analyze":
            words = len(params["text"].split())
            result = {
                "words": words,
                "est_minutes": words / 150,
                "phoneme_coverage": 0.9,
                "missing_phonemes": ["ZH"],
                "level": "zero_shot",
                "message": "fake",
                "parts": [],
            }
        elif method == "tts.generate":
            if not any(v["id"] == params.get("voice_id") for v in VOICES):
                raise KeyError("voice")
            job = next_job()
            threading.Thread(target=tts_job, args=(data_dir, job, params), daemon=True).start()
            result = {"job": job}
        elif method == "voices.design":
            threading.Thread(target=design_job, args=(data_dir, rid, params), daemon=True).start()
            return
        elif method == "voices.design_cancel":
            DESIGN_CANCEL.set()
            result = {"cancelled": True}
        elif method == "voices.design_takes":
            result = {"takes": design_takes(data_dir)}
        elif method == "voices.design_delete":
            for t in design_takes(data_dir):
                if params.get("all") or t["id"] == params.get("id"):
                    shutil.rmtree(data_dir / "design" / t["id"])
            result = {"takes": design_takes(data_dir)}
        elif method == "tts.cancel":
            CANCELLED.add(params.get("job"))
            result = {}
        elif method == "outputs.list":
            out = data_dir / "outputs"
            names = sorted((p.name for p in out.iterdir()), reverse=True) if out.is_dir() else []
            result = {
                "results": [
                    {
                        "id": Path(n).stem,
                        "kind": "speak",
                        "name": n,
                        "path": str((out / n).absolute()),
                        "duration_s": 1.0,
                        "voice_name": "Fake voice",
                        "text": "Hello there.",
                    }
                    for n in names
                    if n.endswith(".wav")
                ],
                "more": False,
            }
        elif method == "text.import":
            result = import_text(params["path"])
        elif method == "book.start":
            if not any(v["id"] == params.get("voice_id") for v in VOICES):
                raise KeyError("voice")
            book_id = f"book{len(BOOKS) + 1}"
            book = {
                "id": book_id,
                "title": params["title"],
                "params": params,
                "chapters": [dict(c) for c in params["chapters"]],
                "folder": str((data_dir / "outputs" / "books" / params["title"]).absolute()),
            }
            BOOKS[book_id] = book
            result = start_book(data_dir, book)
        elif method == "book.pause":
            BOOKS[params["id"]]["pause"] = True
            result = {}
        elif method == "book.resume":
            result = start_book(data_dir, BOOKS[params["id"]])
        elif method == "book.get":
            book = BOOKS[params["id"]]
            result = {
                **book_summary(book),
                "settings": book["params"],
                "chapter_list": [
                    {"index": i, "title": c["title"], "status": "done" if c.get("done") else "waiting"}
                    for i, c in enumerate(book["chapters"])
                ],
            }
        elif method == "book.list":
            result = {"books": [book_summary(b) for b in BOOKS.values()]}
        elif method == "shutdown":
            send({"id": rid, "result": {}})
            log("shutdown requested")
            os._exit(0)
        else:
            send({"id": rid, "error": {"code": "not_found", "message": f"unknown method {method}"}})
            return
        send({"id": rid, "result": result})
    except KeyError as e:
        send({"id": rid, "error": {"code": "not_found", "message": f"not found: {e}"}})
    except BadRequest as e:
        send({"id": rid, "error": {"code": "bad_request", "message": str(e)}})
    except Exception as e:
        send({"id": rid, "error": {"code": "internal", "message": str(e)}})


def main():
    args = sys.argv[1:]
    if not args or args[0] != "serve":
        log("usage: serve --runtime X --data-dir Y")
        return 2
    data_dir = Path(args[args.index("--data-dir") + 1])
    log(f"starting, data dir {data_dir}")
    time.sleep(0.3)
    send({"event": "ready", "data": hello()})
    for raw in sys.stdin:
        line = raw.strip()
        if not line:
            continue
        try:
            req = json.loads(line)
        except json.JSONDecodeError:
            log(f"bad json: {line}")
            continue
        handle(data_dir, req)
    log("stdin closed, exiting")
    return 0


if __name__ == "__main__":
    sys.exit(main())
