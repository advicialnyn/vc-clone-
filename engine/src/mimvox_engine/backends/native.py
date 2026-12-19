"""A man's and a woman's recording in each language dots.tts reads for a voice VoxCPM2 designed: the pronunciation is
theirs, the voice the designed one."""

from __future__ import annotations

import functools
import json
import math
from dataclasses import dataclass
from pathlib import Path

FOLDER = Path(__file__).absolute().parent.parent / "assets" / "native" / "fleurs"


@dataclass(frozen=True)
class Clip:
    path: Path
    text: str
    f0: float


@functools.cache
def clips() -> dict[str, list[Clip]]:
    found = json.loads((FOLDER / "clips.json").read_text(encoding="utf-8"))["clips"]
    return {lang: [Clip(FOLDER / c["file"], c["text"], c["f0"]) for c in of] for lang, of in found.items()}


def nearest(lang: str, f0: float | None) -> Clip:
    """The clip whose pitch is closest: a woman read from a man's recording came out 26 Hz lower than designed."""
    of = clips()[lang]
    return min(of, key=lambda c: abs(math.log2(f0 / c.f0))) if f0 else of[0]
