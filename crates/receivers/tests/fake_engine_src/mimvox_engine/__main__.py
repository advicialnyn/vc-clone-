"""An engine that makes blocks without a model: the result is the reference clip and the text behind it. A text of
``wait`` is answered only once it is cancelled, ``crash`` ends the engine. ``<data>/asked`` has every request."""

import json
import os
import shutil
import sys
from pathlib import Path


def send(message: dict) -> None:
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()


def main() -> int:
    args = sys.argv[1:]
    data = Path(args[args.index("--data-dir") + 1])
    shutil.rmtree(data / "tmp", ignore_errors=True)
    hello = {"version": "fake", "commercial": "--commercial" in args and not (data / "personal").is_file()}
    card = f"Fake card {os.environ.get('CUDA_VISIBLE_DEVICES', '')}".strip()
    state = {"device": card, "models": [{"id": "chatterbox", "status": "idle"}], "busy": False, "converts": "ready"}
    waiting = None
    send({"event": "ready", "job": None, "data": hello})
    for line in sys.stdin:
        request = json.loads(line)
        rid, method, params = request["id"], request["method"], request["params"]
        with (data / "asked").open("a", encoding="utf-8") as asked:
            asked.write(json.dumps([method, params]) + "\n")
        if method == "block.synth":
            text = params["text"]
            if text == "crash":
                return 1
            if text == "wait":
                waiting = rid
                send({"event": "test.waiting", "job": None, "data": {}})
            elif text == "bad":
                send({"id": rid, "error": {"code": "bad_request", "message": "no", "reason": "language"}})
            else:
                clip = Path(params["reference"]).read_bytes()
                Path(params["out"]).write_bytes(clip + text.encode())
                converted = {}
                if convert := params.get("convert"):
                    voice = Path(convert["voice"])
                    Path(params["out"]).write_bytes(voice.read_bytes()[:5] + b" " + text.encode())
                    converted = {"converted": True}
                result = {
                    "path": params["out"],
                    "duration_s": 1.5,
                    "elapsed_s": 0.5,
                    "device": "Fake card",
                    **converted,
                }
                send({"id": rid, "result": result})
        elif method == "block.cancel":
            send({"id": rid, "result": {}})
            if waiting == params["id"]:
                send({"id": waiting, "error": {"code": "cancelled", "message": "cancelled"}})
                waiting = None
        elif method == "block.state":
            send({"id": rid, "result": state})
        elif method == "hello":
            send({"id": rid, "result": hello})
        else:
            send({"id": rid, "result": {}})
        if method == "shutdown":
            return 0
        if method == "test.busy":
            state["busy"] = True
            send({"event": "block.state", "job": None, "data": state})
    return 0


sys.exit(main())
