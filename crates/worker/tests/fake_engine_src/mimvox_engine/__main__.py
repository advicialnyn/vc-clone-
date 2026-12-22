"""An engine that speaks half a second of silence. ``<data>/says`` names the licence its hello has instead of its own.

A text ``FAIL <code>`` fails with that code. ``DIE`` ends the engine after its answer and ``DIE NOW`` before it;
``SILENT`` and ``SILENT NOW`` say nothing more from there on. ``LOADING ONCE`` is refused as still loading the first
time, ``LOADING SLOWLY`` too but for a second, and ``CANNOT LOAD`` every time, with a ``models`` event of settled
models after the first refusal;
``LOADING FOREVER`` every time without one. ``NOT INSTALLED`` is refused with the same code and no reason. Once its
language is ``deaf`` or it has spoken ``DEAF`` it reads no request any more. ``REFUSE <reason>`` is refused with that
reason and a message that names a voice, and ``BREAK <reason>`` fails so after the answer.

Licence number 101 gets no hello, 102 an engine that prints to stderr and ends with code 5, and 103 another licence.
``FAKE_ENGINE_NOTES`` names a folder for what the engine was asked, instead of its data folder. There ``found.json``
lists what the data folder held at the start, and ``alive`` changes for as long as the engine is stuck.

A book's chapters are half a second of silence each. In a chapter's text ``FAIL <code>`` fails the book there, ``DIE``
ends the engine and ``PAUSE`` pauses the book; ``LOST`` is read without its ``book.chapter``, and with ``NO M4B`` the
M4B cannot be made.

It has the parts for a dub, or those that ``<data>/parts`` names. A media file's first line is ``duration <seconds>``; a
line ``FAIL <code>`` fails its dub, ``CRASH`` too but with ``job.error``, and with ``NO SIDECAR`` its result has
none."""

import json
import os
import sys
import time
import wave
from pathlib import Path


def send(message: dict) -> None:
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def stuck(notes: Path) -> None:
    for beat in range(12000):
        (notes / "alive").write_text(str(beat))
        time.sleep(0.05)


def silence(path: Path) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(44100)
        out.writeframes(bytes(44100))


def speak(outputs: Path, job: str, params: dict) -> None:
    text = params["text"]
    if text.startswith("FAIL "):
        error = {"code": text.split()[1], "message": "The engine refuses this text."}
        send({"event": "tts.error", "job": job, "data": error})
        return
    fmt = params.get("output_format", "wav")
    path = outputs / f"{job}.{fmt}"
    silence(path)
    path.with_suffix(".result.json").write_text(json.dumps({"version": 1, "kind": "speak", "path": str(path)}))
    chunk = {"index": 0, "path": str(path), "duration_s": 0.5, "segments": 1, "ready_s": 0.1, "rtf": 0.2}
    send({"event": "tts.chunk", "job": job, "data": chunk})
    done = {"path": str(path), "path_play": str(path), "format": fmt, "duration_s": 0.5, "elapsed_s": 0.1}
    send({"event": "tts.done", "job": job, "data": done})


def read_book(folder: Path, job: str, params: dict, chapters: list[dict]) -> bool:
    """False when the engine is to end."""

    def tell(event: str, **data: object) -> None:
        send({"event": event, "job": job, "data": {"id": "x", **data}})

    fmt = params.get("output_format", "wav")
    for index, chapter in enumerate(chapters):
        text = chapter["text"]
        if text == "DIE":
            return False
        if text == "PAUSE":
            tell("book.paused", status="paused")
            return True
        if text.startswith("FAIL "):
            tell("book.error", code=text.split()[1], message="The engine cannot read this chapter.")
            return True
        path = folder / f"{chapter['number']:02} - {chapter['title']}.{fmt}"
        silence(path)
        read = {"percent": 100 * (index + 1) / len(chapters), "audio_s": 0.5 * (index + 1)}
        tell("book.progress", chapter=index, chapters=len(chapters), **read)
        if text == "LOST":
            continue
        tell("book.chapter", index=index, title=chapter["title"], path=str(path), duration_s=0.5, **read)
    m4b = folder / "x.m4b" if params.get("m4b") and all(c["text"] != "NO M4B" for c in chapters) else None
    if m4b:
        m4b.write_bytes(b"m4b")
    tell("book.done", m4b=m4b and str(m4b), chapters=len(chapters), percent=100.0, audio_s=0.5 * len(chapters))
    return True


def dub(outputs: Path, job: str, params: dict) -> None:
    def tell(event: str, **data: object) -> None:
        send({"event": event, "job": job, "data": data})

    lines = Path(params["path"]).read_text().splitlines()
    tell("redub.progress", stage="transcribe", pct=25.0)
    failed = next((line.split()[1] for line in lines if line.startswith("FAIL ")), None)
    if failed:
        tell("redub.error", code=failed, message="The engine cannot dub this file.")
        return
    if "CRASH" in lines:
        tell("job.error", code="internal", message="The job crashed.")
        return
    fmt = params.get("output_format", "wav")
    path = outputs / f"redub_{job}.{fmt}"
    silence(path)
    video = path.with_suffix(".mp4") if params.get("output") == "video" else None
    if video:
        video.write_bytes(b"mp4")
    if "NO SIDECAR" not in lines:
        path.with_suffix(".result.json").write_text(json.dumps({"version": 1, "kind": "redub", "path": str(path)}))
    tell("redub.progress", stage="save", pct=100.0)
    files = {"path": str(path), "path_play": str(path), "video_path": video and str(video)}
    segments = [{"start": 0, "end": 1, "text": "Hi."}]
    tell("redub.done", **files, format=fmt, duration_s=0.5, mode="dub", segments=segments)


def main() -> int:
    args = sys.argv[1:]
    data = Path(args[args.index("--data-dir") + 1])
    notes = Path(os.environ.get("FAKE_ENGINE_NOTES", data))
    (notes / "argv.txt").write_text(" ".join(args))
    (notes / "found.json").write_text(json.dumps(sorted(p.name for p in data.iterdir())))
    (notes / "index_dir.txt").write_text(os.environ.get("MIMVOX_INDEX_DIR", ""))
    (notes / "no_downloads.txt").write_text(os.environ.get("MIMVOX_NO_DOWNLOADS", ""))
    (notes / "requests.jsonl").write_text("")
    number = int(args[args.index("--commercial") + 1])
    if number == 101:
        stuck(notes)
    if number == 102:
        sys.stderr.write("The voice Taras Secret is broken.\n")
        return 5
    says = data / "says"
    licence = says.read_text() if says.is_file() else f"MVX-{11 if number == 103 else number:07}"
    named = data / "parts"
    parts = named.read_text().split() if named.is_file() else ["speech", "translation", "music_removal"]
    hello = {"version": "fake", "commercial": True, "licence": licence or None, "components": parts}
    send({"event": "ready", "job": None, "data": hello})
    send({"event": "models", "job": None, "data": {"tts": "loading", "rvc": "loading"}})
    imported = jobs = refused = 0
    for line in sys.stdin:
        request = json.loads(line)
        with (notes / "requests.jsonl").open("a") as requests:
            requests.write(line)
        method, params = request["method"], request.get("params", {})
        if method == "tts.generate":
            text = params["text"]
            if text == "DIE NOW":
                return 3
            if text == "SILENT NOW":
                continue
            named = {"code": "bad_request", "message": "The origin of the voice Taras Secret is not known."}
            if text.startswith("REFUSE "):
                error = {**named, "reason": text.removeprefix("REFUSE "), "detail": "taras-secret"}
                send({"id": request["id"], "error": error})
                continue
            if text == "NOT INSTALLED":
                send({"id": request["id"], "error": {"code": "not_ready", "message": "The model is not installed."}})
                continue
            if text in ("LOADING FOREVER", "CANNOT LOAD") or (
                text in ("LOADING ONCE", "LOADING SLOWLY") and not refused
            ):
                refused += 1
                error = {"code": "not_ready", "message": f"Still loading ({refused}).", "reason": "loading"}
                send({"id": request["id"], "error": error})
                if refused == 1 and text != "LOADING FOREVER":
                    if text == "LOADING SLOWLY":
                        time.sleep(1)
                    rvc = "missing" if text == "CANNOT LOAD" else "ready"
                    send({"event": "models", "job": None, "data": {"tts": "ready", "rvc": rvc}})
                continue
            jobs += 1
            send({"id": request["id"], "result": {"job": f"job-{jobs}", "segments": 1}})
            if text == "DIE":
                return 3
            if text == "SILENT":
                continue
            if text.startswith("BREAK "):
                error = {**named, "reason": text.removeprefix("BREAK ")}
                send({"event": "tts.error", "job": f"job-{jobs}", "data": error})
                continue
            speak(data / "outputs", f"job-{jobs}", params)
            if text == "DEAF":
                stuck(notes)
        elif method == "book.start":
            jobs += 1
            chapters = [c for c in params["chapters"] if c["text"].strip()]
            answer = {"id": "x", "job": f"job-{jobs}", "chapters": len(chapters)}
            send({"id": request["id"], "result": answer})
            if not read_book(data / "outputs" / "books" / "x", f"job-{jobs}", params, chapters):
                return 3
        elif method == "redub.probe":
            first = Path(params["path"]).read_text().splitlines()[0]
            probed = {"duration_s": float(first.removeprefix("duration ")), "has_audio": True, "has_video": True}
            send({"id": request["id"], "result": probed})
        elif method == "redub.dub":
            jobs += 1
            send({"id": request["id"], "result": {"job": f"job-{jobs}"}})
            dub(data / "outputs", f"job-{jobs}", params)
        elif method == "voices.import":
            imported += 1
            send({"id": request["id"], "result": {"voice": {"id": f"imported-{imported}"}}})
        else:
            send({"id": request["id"], "result": {}})
        if method == "shutdown":
            return 0
        if params.get("language") == "deaf":
            stuck(notes)
    return 0


sys.exit(main())
