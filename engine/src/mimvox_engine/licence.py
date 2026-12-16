"""The licence this engine runs under: the number its generated speech is marked with."""

from __future__ import annotations

import re

from . import marknumber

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


def label(number: int) -> str:
    return f"MVX-{number:07d}"


def parse(text: object) -> int | None:
    """The number of a :func:`label`, or None."""
    found = re.fullmatch(r"MVX-(\d{7})", text) if isinstance(text, str) else None
    return int(found[1]) if found and 0 < int(found[1]) < marknumber.COUNT else None
