"""Normox, our own small model that writes numbers, dates, units and abbreviations as words (``engine/vendor/normox``).
Setup downloads its models into ``<runtime>/models/normox``; five languages need none. Only used when asked for."""

from __future__ import annotations

import logging
import re
import sys
import threading
from difflib import SequenceMatcher
from pathlib import Path
from typing import TYPE_CHECKING, Any, NamedTuple

from . import aio, config
from .i18n import t
from .registry import Context, EngineError, method

if TYPE_CHECKING:
    from collections.abc import Iterator

log = logging.getLogger(__name__)

VENDOR = Path(__file__).resolve().parents[2] / "vendor" / "normox"
LANGUAGES = VENDOR / "languages"
WITHOUT_MODEL = frozenset({"hi", "id", "ja", "ko", "zh"})

_CJK = "\u3040-\u30ff\u3400-\u9fff"
# A style mark or ARPAbet phonemes, as in "[laugh]" and "[B EY1 S]": one token that never changes.
# Right after a digit it is a unit: "4.5[m]".
_PROTECTED = r"(?<!\d)\[(?:[A-Za-z]+|[A-Z]{1,2}[0-2]?(?: [A-Z]{1,2}[0-2]?)*)\]"
# \w leaves out the vowel signs and accents that stand after a letter.
_SIGNS = "\u0300-\u036f\u0591-\u05c7\u064b-\u065f\u0900-\u0963\u0966-\u109f\u1780-\u17d3"
_TOKEN = re.compile(rf"{_PROTECTED}|[{_CJK}]|(?:[^\W{_CJK}]|[{_SIGNS}])+|[^\w\s]")
_KEPT = re.compile(_PROTECTED)
# Normox writes these as a plain apostrophe; that alone is no change, and the text keeps its own sign.
_APOSTROPHES = str.maketrans(dict.fromkeys("’ʼ‘`´", "'"))

# Under this share the model's choice counts as unsure. On web text that marks 7 % of the changes: one in three of them
# is wrong, and together they are a third of all wrong ones.
_SURE = 0.9
# Other readings of an unsure change, the likely ones first.
_OTHERS, _LIKELY = 3, 0.02

_models: list[Path | None] = [None]
_readers: dict[str, Any] = {}
_lock = threading.Lock()


class Piece(NamedTuple):
    """``was`` is what stood there in the text, None for a part that stays. ``others`` are more readings of a change
    that Normox is not ``sure`` of."""

    text: str
    was: str | None = None
    sure: bool = True
    others: tuple[str, ...] = ()


class _Change(NamedTuple):
    start: int
    end: int
    said: str
    at: int  # where ``said`` stands in the new line


def configure(runtime: dict[str, Any]) -> None:
    root = config.runtime_root(runtime)
    _models[0] = root / "models" / "normox" if root else None
    with _lock:
        _readers.clear()


def _model(lang: str) -> Path | None:
    return _models[0] / f"normox-{lang}.safetensors" if _models[0] else None


def languages() -> list[str]:
    """Those it reads now: with their model where they need one."""
    known = sorted(folder.name for folder in LANGUAGES.iterdir()) if LANGUAGES.is_dir() else []
    return [c for c in known if c in WITHOUT_MODEL or ((path := _model(c)) is not None and path.is_file())]


def _reader(lang: str) -> Any:
    if lang not in _readers:
        if str(VENDOR) not in sys.path:
            sys.path.append(str(VENDOR))
        from mimvox_normalizer.language import Language
        from mimvox_normalizer.light import Normox
        from mimvox_normalizer.text import Reader

        path = _model(lang)
        model = None if lang in WITHOUT_MODEL or path is None else Normox.load(path)
        _readers[lang] = Reader(Language(lang, LANGUAGES), model, model and model.letters)
    return _readers[lang]


def _glued(tokens: list[re.Match[str]], i: int) -> bool:
    return tokens[i - 1].end() == tokens[i].start()


def _changes(line: str, said: str) -> Iterator[_Change]:
    """What to replace in ``line`` to get ``said``, as whole words."""
    old, new = (list(_TOKEN.finditer(text.translate(_APOSTROPHES))) for text in (line, said))
    matcher = SequenceMatcher(None, [m[0] for m in old], [m[0] for m in new], autojunk=False)
    spans: list[list[int]] = []
    for tag, *span in matcher.get_opcodes():
        if tag == "equal":
            continue
        a, b, c, d = span
        if a == b or c == d:  # nothing to show on one side: a neighbour comes along
            if a and c:
                a, c = a - 1, c - 1
            elif b < len(old) and d < len(new):
                b, d = b + 1, d + 1
        # "km/hour" -> "kilometers per hour": a space that came or went belongs to the change.
        while a and c and _glued(old, a) != _glued(new, c):
            a, c = a - 1, c - 1
        while b < len(old) and d < len(new) and _glued(old, b) != _glued(new, d):
            b, d = b + 1, d + 1
        if spans and (
            a <= spans[-1][1] or not re.search(r"[\w\s]", line[old[spans[-1][1] - 1].end() : old[a].start()])
        ):
            spans[-1][1], spans[-1][3] = b, d
        else:
            spans.append([a, b, c, d])
    for a, b, c, d in spans:
        if not any(_KEPT.fullmatch(m[0]) for m in old[a:b]):
            yield _Change(old[a].start(), old[b - 1].end(), said[new[c].start() : new[d - 1].end()], new[c].start())


def _other(said: str, chosen: str, reading: str) -> str | None:
    """``said`` with another ``reading``, which begins a sentence or stands beside a full stop as the chosen one did."""
    if chosen not in said and chosen:
        chosen, reading = chosen[0].upper() + chosen[1:], reading[:1].upper() + reading[1:]
    return said.replace(chosen, reading, 1) if chosen and chosen in said else None


def _doubt(change: _Change, spoken: list[Any]) -> tuple[bool, tuple[str, ...]]:
    """Whether the model was sure of what it put into a change, and what else could stand there."""
    sure, found, at = True, {}, 0
    for piece in spoken:
        start, at = at - change.at, at + len(piece.said)
        end = at - change.at
        if len(piece.options) < 2 or piece.options[0][1] >= _SURE or end <= 0 or start >= len(change.said):
            continue
        sure = False
        inside = piece.said[max(0, -start) : len(change.said) - start]
        for reading, share in piece.options[1:]:
            if share >= _LIKELY and (other := _other(inside, piece.options[0][0], reading)):
                whole = change.said[: max(0, start)] + other + change.said[max(0, start) + len(inside) :]
                found[whole] = max(share, found.get(whole, 0))
    found.pop(change.said, None)
    return sure, tuple(sorted(found, key=lambda whole: -found[whole])[:_OTHERS])


def pieces(text: str, lang: str) -> list[Piece]:
    """The text in order, changed and unchanged parts. Their ``was`` (or ``text``) together are ``text``."""
    out: list[Piece] = []
    with _lock:
        reader = _reader(lang)
        for line in text.splitlines(keepends=True):
            at, body = 0, line.rstrip("\r\n")
            spoken = reader.pieces(body)
            said = "".join(p.said for p in spoken)
            for change in _changes(body, said) if said != body else ():
                if change.start > at:
                    out.append(Piece(line[at : change.start]))
                out.append(Piece(change.said, line[change.start : change.end], *_doubt(change, spoken)))
                at = change.end
            out.append(Piece(line[at:]))
    return [p for p in out if p.text or p.was]


def read(text: str, lang: str) -> str:
    """The text to speak. Without Normox, or when it fails, ``text``: the voice models have rules of their own."""
    if lang not in languages():
        return text
    try:
        return "".join(p.text for p in pieces(text, lang))
    except Exception:
        log.exception("Normox could not read a text in %s", lang)
        return text


async def say(text: str, lang: str, on: bool) -> str:
    return await aio.run_io(read, text, lang) if on else text


def asked(params: dict[str, Any]) -> bool:
    on = params.get("normox", False)
    if not isinstance(on, bool):
        raise EngineError("bad_request", "'normox' must be true or false")
    return on


def _answer(p: Piece) -> dict[str, Any]:
    if p.was is None:
        return {"text": p.text}
    return {"text": p.text, "was": p.was, **({} if p.sure else {"sure": False, "others": list(p.others)})}


@method("text.normox")
async def text_normox(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    text, lang = params.get("text"), params.get("language")
    if not isinstance(text, str) or not isinstance(lang, str):
        raise EngineError("bad_request", "'text' and 'language' must be strings")
    lang = lang.lower()
    if lang not in await aio.run_io(languages):
        raise EngineError("bad_request", t("normox.no_language"), f"Normox does not read {lang!r} here")
    try:
        found = await aio.run_io(pieces, text, lang)
    except Exception as error:
        log.exception("Normox could not read a text in %s", lang)
        raise EngineError("internal", t("normox.failed")) from error
    return {"pieces": [_answer(p) for p in found]}
