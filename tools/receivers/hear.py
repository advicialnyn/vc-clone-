"""Checks of what was said: Whisper on every segment, and how alike the voices of segments are.

`words <job.json>` runs with the engine's Python, `voices <job.json>` with Chatterbox's. The job names `models` (the
runtime's folder of models) and `segments`: `[{"file","start","end"}]`. Answers a JSON list on the last line.
"""

from __future__ import annotations

import json
import subprocess
import sys
from pathlib import Path
from typing import Any

import numpy as np

RATE = 16000


def cut(segments: list[dict[str, Any]]) -> list[np.ndarray]:
    sound: dict[str, np.ndarray] = {}
    for s in segments:
        if s["file"] not in sound:
            args = ["ffmpeg", "-v", "error", "-i", s["file"], "-ac", "1", "-ar", str(RATE), "-f", "f32le", "-"]
            sound[s["file"]] = np.frombuffer(subprocess.run(args, capture_output=True, check=True).stdout, np.float32)
    return [sound[s["file"]][int(s["start"] * RATE) : int(s["end"] * RATE)].copy() for s in segments]


def words(job: dict[str, Any]) -> list[str]:
    import whisper

    model = whisper.load_model(str(Path(job["models"]) / "whisper" / "large-v3-turbo.pt"), device="cuda")
    said = []
    for clip in cut(job["segments"]):
        quiet = np.zeros(RATE // 4, np.float32)
        heard = model.transcribe(
            np.concatenate([quiet, clip, quiet]),
            language=job["language"],
            temperature=0,
            condition_on_previous_text=False,
        )
        said.append(heard["text"].strip())
    return said


def voices(job: dict[str, Any]) -> list[list[float]]:
    import torch
    from chatterbox.models.voice_encoder import VoiceEncoder

    model = VoiceEncoder()
    model.load_state_dict(torch.load(Path(job["models"]) / "chatterbox" / "ve.pt", map_location="cpu"))
    model.to("cpu").eval()
    return [[round(float(x), 5) for x in v] for v in model.embeds_from_wavs(cut(job["segments"]), sample_rate=RATE)]


if __name__ == "__main__":
    task = json.loads(Path(sys.argv[2]).read_text(encoding="utf-8"))
    print(json.dumps({"words": words, "voices": voices}[sys.argv[1]](task)))
