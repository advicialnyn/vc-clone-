"""Rules of one language that its tables cannot hold. They are code in languages/<code>/rules.py."""

import importlib.util
import re
from typing import TYPE_CHECKING, NamedTuple

if TYPE_CHECKING:
    from .language import Key, Language

LETTER = r"[^\W\d_]"
SPACE = "[  ]"


class Found(NamedTuple):
    """A place to say: `key` for the model, or `said` when there is nothing to choose."""

    start: int
    end: int
    key: Key | None
    said: str = ""
    minutes: bool = False
    # A full stop that may belong to the sentence, and a space that the short form ate.
    stop: bool = False
    space: bool = False
    # The word and the number after it that agree: "ч. 5" is "частину п'яту", with the number in the case of the word.
    agrees: tuple = ()


def ahead(text: str, at: int) -> str:
    """The last letters ahead of a place. All of them would make the time for a long text grow with its square."""
    return text[max(0, at - 80) : at]


def either(texts: list[str]) -> str:
    longest_first = sorted(set(texts), key=len, reverse=True)
    return "|".join(re.escape(text).replace(r"\ ", SPACE + "?") for text in longest_first) or "(?!)"


class Rules:
    """Nothing to add. A language with rules of its own has a subclass with this name in its rules.py."""

    # Whether `prepare` and `fixed` read everything, without the way of the other languages.
    alone = False

    def __init__(self, language: Language) -> None:
        self.language = language

    def prepare(self, text: str) -> str:
        """The text with its numbers written in one way."""
        return text

    def fixed(self, _text: str) -> list[Found]:
        """Places that have one reading by the words around them."""
        return []

    def said(self, _found: re.Match[str], _number: int, _decimals: str, _unit: str, _ending: str, _end: int) -> str:
        """The words for a number, which may have a unit and goes up to `_end`, when the place leaves no choice."""
        return ""

    def money_case(self, _text: str, _start: int, _end: int) -> str:
        """The case of the money in "$2 million"."""
        return ""

    def roman(self, _found: re.Match[str], _noun: str, _dot: int) -> list[Found] | None:
        """What to say for a Roman number, None for the way of the other languages."""
        return None

    def finish(self, _text: str, place: Found) -> Found:
        """A place together with what belongs to it in the text after it."""
        return place


def quoted(line: str) -> bool:
    """Whether a straight quote is open at the end of the line. One after a number closes a quote or is an inch."""
    is_open = False
    for sign in re.finditer(r'(\d ?)?"', line):
        is_open = not is_open and not sign[1]
    return is_open


def load(language: Language) -> Rules:
    path = language.folder / "rules.py"
    if not path.exists():
        return Rules(language)
    spec = importlib.util.spec_from_file_location(f"mimvox_normalizer_rules_{language.code}", path)
    assert spec
    assert spec.loader
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module.Rules(language)
