"""The licence this engine runs under: the number its generated speech is marked with."""

from __future__ import annotations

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
