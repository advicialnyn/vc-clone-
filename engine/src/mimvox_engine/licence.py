"""The licence this engine runs under: the number its generated speech is marked with."""

from __future__ import annotations

import logging
import re
from concurrent.futures import ThreadPoolExecutor
from pathlib import Path

from . import marknumber
from .i18n import t
from .registry import EngineError

log = logging.getLogger("mimvox.licence")

# Setup's names of the components whose own licences forbid commercial use.
BLOCKED = ("omnivoice", "ukrainian")
# Values of ``designed_by`` beside a model's name: the user's own recording, and speech Mimvox made without a licence.
RECORDED, UNKNOWN = "none", "unknown"

_number: int | None = None


def load(number: int | None) -> None:
    """None: Personal mode."""
    global _number
    if number is not None and not 0 < number < marknumber.COUNT:
        raise ValueError(f"a licence number is 1 to {marknumber.COUNT - 1}, not {number}")
    _number = number


def commercial() -> bool:
    return _number is not None


def number() -> int:
    """0 in Personal mode."""
    return _number or 0


def not_commercial(designed_by: object) -> bool:
    return designed_by == UNKNOWN or designed_by in BLOCKED


def label(number: int) -> str:
    return f"MVX-{number:07d}"


def parse(text: object) -> int | None:
    """The number of a :func:`label`, or None."""
    found = re.fullmatch(r"MVX-(\d{7})", text) if isinstance(text, str) else None
    return int(found[1]) if found and 0 < int(found[1]) < marknumber.COUNT else None


def read_label(stored: object) -> str | None:
    """The label in a saved file, None when there is none or it is not one."""
    found = parse(stored)
    return label(found) if found else None


def check_book(made_under: object) -> None:
    """A book goes on only in the mode it was started in; under another licence it does."""
    made_commercial = parse(made_under) is not None
    if made_commercial and not commercial():
        raise EngineError("bad_request", t("licence.book_commercial"), reason="commercial_book")
    if commercial() and not made_commercial:
        raise EngineError("bad_request", t("licence.book_personal"), reason="personal_book")


def _made_personal(path: str | Path) -> bool:
    from . import audio_util, media, results

    tag = media.own_tag(path)
    personal = audio_util.tag_licence(tag) is None if tag else results.made_personal(path)
    if personal is None:
        log.warning("cannot tell whether %s was made in Personal mode: it passes", path)
    return bool(personal)


def check_file(*paths: str | Path) -> None:
    """Blocking. Commercial mode takes no speech that Mimvox made without a licence; any other file passes."""
    if commercial():
        with ThreadPoolExecutor(8) as pool:
            personal = [str(p) for p, found in zip(paths, pool.map(_made_personal, paths)) if found]
        if personal:
            raise EngineError("bad_request", t("licence.file_personal"), ", ".join(personal), reason="personal_file")
