"""An engine that speaks half a second of silence. A text ``FAIL <code>`` fails with that code; ``DIE`` ends the engine
after its answer and ``DIE NOW`` before it."""

import json
import sys
import wave
from pathlib import Path


def send(message: dict) -> None:
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def speak(outputs: Path, job: str, params: dict) -> None:
    text = params["text"]
    if text.startswith("FAIL "):
        error = {"code": text.split()[1], "message": "The engine refuses this text."}
        send({"event": "tts.error", "job": job, "data": error})
        return
    fmt = params.get("output_format", "wav")
    path = outputs / f"{job}.{fmt}"
    outputs.mkdir(exist_ok=True)
    with wave.open(str(path), "wb") as out:
        out.setnchannels(1)
        out.setsampwidth(2)
        out.setframerate(44100)
        out.writeframes(bytes(44100))
    path.with_suffix(".result.json").write_text(json.dumps({"version": 1, "kind": "speak", "path": str(path)}))
    chunk = {"index": 0, "path": str(path), "duration_s": 0.5, "segments": 1, "ready_s": 0.1, "rtf": 0.2}
    send({"event": "tts.chunk", "job": job, "data": chunk})
    done = {"path": str(path), "path_play": str(path), "format": fmt, "duration_s": 0.5, "elapsed_s": 0.1}
    send({"event": "tts.done", "job": job, "data": done})


def main() -> int:
    args = sys.argv[1:]
    data = Path(args[args.index("--data-dir") + 1])
    (data / "argv.txt").write_text(" ".join(args))
    send({"event": "ready", "job": None, "data": {"version": "fake", "commercial": "--commercial" in args}})
    imported = jobs = 0
    for line in sys.stdin:
        request = json.loads(line)
        with (data / "requests.jsonl").open("a") as requests:
            requests.write(line)
        method, params = request["method"], request.get("params", {})
        if method == "tts.generate":
            if params["text"] == "DIE NOW":
                return 3
            jobs += 1
            send({"id": request["id"], "result": {"job": f"job-{jobs}", "segments": 1}})
            if params["text"] == "DIE":
                return 3
            speak(data / "outputs", f"job-{jobs}", params)
        elif method == "voices.import":
            imported += 1
            send({"id": request["id"], "result": {"voice": {"id": f"imported-{imported}"}}})
        else:
            send({"id": request["id"], "result": {}})
        if method == "shutdown":
            return 0
    return 0


sys.exit(main())
