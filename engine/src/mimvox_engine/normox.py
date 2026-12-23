"""Normox, our own small model that writes numbers, dates, units and abbreviations as words (``engine/vendor/normox``).
The first use downloads its models into ``<runtime>/models/normox``; five languages need none."""

from __future__ import annotations

import asyncio
import contextlib
import hashlib
import http.client
import logging
import os
import re
import socket
import ssl
import sys
import threading
import time
import urllib.error
import urllib.request
from difflib import SequenceMatcher
from pathlib import Path
from typing import TYPE_CHECKING, Any, NamedTuple

from . import aio, config
from .i18n import t
from .registry import Context, EngineError, method, system_error

if TYPE_CHECKING:
    from collections.abc import Callable, Iterator

log = logging.getLogger(__name__)

VENDOR = Path(__file__).resolve().parents[2] / "vendor" / "normox"
LANGUAGES = VENDOR / "languages"
WITHOUT_MODEL = frozenset({"hi", "id", "ja", "ko", "zh"})
# The release of the code in VENDOR and of the models, each with its size and SHA-256.
VERSION = "0.5.7"
URL = "https://huggingface.co/tarpetos/normox/resolve/526a00cb95ee04b403c55d849fa5189d8a2b2be5/{}/normox.safetensors"
MODELS = {
    "cs": (2_489_896, "5f0da0ff122b8335d8f7e8c723cbc8e9c38b61937af587e8567adab822468a4b"),
    "de": (2_481_580, "9e2a7924a0cde418eed30981d2b9f36083020647f6b6b986bdeb26ef55236191"),
    "en": (2_470_484, "63f6ea64b292e04f2a628e241fc2a379a50039c1ff64b4413cc4d416fa7d877f"),
    "es": (2_467_712, "f9ff9082b622c28d7a9c7f0d0b9a15125a94abeb71f4e04f6eb32c101a910aae"),
    "fr": (2_475_244, "acf345a55b1dc429bf0a2e421e384afb3e06eaea76416abe9c6b3ebd98589b50"),
    "it": (2_470_484, "bb069788cc09f73d2faea13dec62cbb8e52b69482b614d40700cef44af361b21"),
    "pl": (2_479_592, "92dbcdafed58f49f5ea3becc306ce223574fbf02380b516f9078e5a477d1d3dc"),
    "pt": (2_462_160, "24ad8a0472e3ef3229288f1d8e9ec5295458ad6d708612f13b243c915ab0ace7"),
    "ru": (2_483_552, "eec845f869b9396530dfff2184f9430cde6b2bcef3ac848fbc90f64f3a98996c"),
    "tr": (2_460_964, "75156182e6511b4e122b60352a6718058d2a4cf27b82e398c7ce8928a6fb518c"),
    "uk": (2_476_424, "88eb0b5621b1935e3d3a4d6a00e273237cae6b93d45751e05345a460f9710b48"),
}
# Of a download: the time for all addresses of a host together, and for one answer.
_CONNECT_S, _TIMEOUT_S, _TRIES = 10.0, 20.0, 2
# After a failed download older models read for so long before it is tried again.
_AGAIN_S = 300.0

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
# A place in a book is known by what stands around it, so it is found again after chapters are split or joined.
_AROUND = 40
_PLACE = ("before", "was", "after", "said")
_READINGS_MAX = 20_000

_models: list[Path | None] = [None]
_readers: dict[str, Any] = {}
_lock = threading.Lock()
# Files found to be this version's, by language.
_current: set[str] = set()
_fetching: list[asyncio.Task[EngineError | None] | None] = [None]
_failed = [float("-inf")]
_jobs = [0]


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
    _current.clear()
    with _lock:
        _readers.clear()


def _model(lang: str) -> Path | None:
    return _models[0] / f"normox-{lang}.safetensors" if _models[0] else None


def _there(lang: str) -> bool:
    path = _model(lang)
    return path is not None and path.is_file()


def languages() -> list[str]:
    return sorted(WITHOUT_MODEL | MODELS.keys()) if LANGUAGES.is_dir() else []


def _outdated() -> list[str]:
    """The languages whose model is missing or from another version."""
    for lang, (_, sha256) in MODELS.items():
        path = _model(lang)
        known = lang in _current or not path or not path.is_file()
        if not known and hashlib.sha256(path.read_bytes()).hexdigest() == sha256:
            _current.add(lang)
    return [lang for lang in MODELS if lang not in _current or not _there(lang)]


def _trusted() -> ssl.SSLContext:
    context = ssl.create_default_context()
    with contextlib.suppress(ImportError):  # some systems keep their certificates where Python does not look
        import certifi

        context.load_verify_locations(certifi.where())
    return context


def _connect(address: tuple[str, int], timeout: float, source: tuple[str, int] | None = None) -> socket.socket:
    """``socket.create_connection`` gives each address the whole time; behind a firewall that drops packets a host with
    eight of them takes minutes."""
    end = time.monotonic() + _CONNECT_S
    found = socket.getaddrinfo(*address, type=socket.SOCK_STREAM)
    error: OSError = TimeoutError(f"{address[0]} does not answer")
    for left, (family, kind, protocol, _, where) in zip(range(len(found), 0, -1), found, strict=True):
        try:
            sock = socket.socket(family, kind, protocol)
        except OSError as failed:  # no IPv6 here
            error = failed
            continue
        try:
            sock.settimeout(max(end - time.monotonic(), 0.1) / left)
            if source:
                sock.bind(source)
            sock.connect(where)
            sock.settimeout(timeout)
        except OSError as failed:
            sock.close()
            error = failed
        else:
            return sock
    raise error


class _Https(urllib.request.HTTPSHandler):
    def https_open(self, request: urllib.request.Request) -> http.client.HTTPResponse:
        def connection(host: str, **how: Any) -> http.client.HTTPSConnection:
            made = http.client.HTTPSConnection(host, **how)
            made._create_connection = _connect  # type: ignore[attr-defined]
            return made

        return self.do_open(connection, request, context=self._context)  # type: ignore[attr-defined, arg-type]


def _silent(error: Exception) -> bool:
    """No connection at all: the same again would only take as long again."""
    return isinstance(error, TimeoutError) or isinstance(getattr(error, "reason", None), OSError)


def _put(part: Path, path: Path, lang: str) -> None:
    for attempt in range(5):  # Windows: an antivirus may hold the new file for a moment
        try:
            with _lock:  # Windows replaces no file that is being read
                part.replace(path)
                _readers.pop(lang, None)
        except PermissionError:
            if attempt == 4:
                raise
            time.sleep(0.05 * (attempt + 1))
        else:
            return


def _download(lang: str, trusted: ssl.SSLContext, got: Callable[[int], None]) -> bytes:
    request = urllib.request.Request(URL.format(lang), headers={"User-Agent": "mimvox"})  # noqa: S310
    data = bytearray()
    with urllib.request.build_opener(_Https(context=trusted)).open(request, timeout=_TIMEOUT_S) as response:
        while block := response.read(1 << 16):
            if aio.closing():
                raise OSError("the engine is closing")
            data += block
            got(len(data))
    if hashlib.sha256(data).hexdigest() != MODELS[lang][1]:
        raise OSError(f"the download of Normox ({lang}) is corrupt")
    return bytes(data)


def _fetch(langs: list[str], progress: Callable[[int], None]) -> None:
    total, done, said = sum(MODELS[lang][0] for lang in langs), 0, -1
    trusted = _trusted()

    def got(size: int) -> None:
        nonlocal said
        pct = min(100 * (done + size) // total, 100)
        if pct > said:
            said = pct
            progress(pct)

    got(0)
    for lang in langs:
        for left in reversed(range(_TRIES)):
            try:
                data = _download(lang, trusted, got)
                break
            except (OSError, http.client.HTTPException) as error:
                if not left or aio.closing() or _silent(error):
                    raise
                log.warning("Normox (%s): %s; trying again", lang, error)
        path = _model(lang)
        assert path is not None
        path.parent.mkdir(parents=True, exist_ok=True)
        part = path.with_name(f"{path.name}.{os.getpid()}.part")
        try:
            part.write_bytes(data)
            _put(part, path, lang)
        finally:
            part.unlink(missing_ok=True)
        _current.add(lang)
        done += len(data)


async def _update(ctx: Context, langs: list[str], first: bool) -> EngineError | None:
    def progress(pct: int) -> None:
        ctx.emit("normox.progress", {"pct": pct, "first": first})

    try:
        await aio.run_io(_fetch, langs, progress)
    except Exception as error:
        log.warning("Normox was not downloaded: %s", error)
        _failed[0] = time.monotonic()
        known = system_error(error)
        failed = EngineError("not_ready", known.message if known else t("normox.offline"), str(error), "normox_models")
        ctx.emit("normox.prepared", {"ok": False, "message": failed.message})
        return failed
    else:
        log.info("Normox: %d model(s) downloaded", len(langs))
        ctx.emit("normox.prepared", {"ok": True})
        return None
    finally:
        _fetching[0] = None


async def prepare(ctx: Context, lang: str) -> None:
    """Has this version's models on disk, all of them, before ``lang`` is read. Callers at the same time share one
    download. When it fails, the models of an older version still work, and for some minutes nobody waits again."""
    if lang not in MODELS:
        return
    if _fetching[0] is None:
        old = await aio.run_io(_outdated)
        if _jobs[0]:  # a job goes on with the models it began with
            old = [c for c in old if not _there(c)]
        if _fetching[0] is None:
            if not old or (_there(lang) and time.monotonic() - _failed[0] < _AGAIN_S):
                return
            old.sort(key=lambda c: c != lang)
            _fetching[0] = aio.spawn(_update(ctx, old, not any(map(_there, MODELS))), name="normox-models")
    failed = await asyncio.shield(_fetching[0])  # it goes on when this caller is cancelled
    if failed and not await aio.run_io(_there, lang):
        raise failed


async def update(ctx: Context) -> None:
    """At start: newer models for someone who has used Normox."""
    if used := next(filter(_there, MODELS), None):
        await prepare(ctx, used)


@contextlib.contextmanager
def job() -> Iterator[None]:
    """While a long text is read, its models stay the same."""
    _jobs[0] += 1
    try:
        yield
    finally:
        _jobs[0] -= 1


def _reader(lang: str) -> Any:
    if lang not in _readers:
        if str(VENDOR) not in sys.path:
            sys.path.append(str(VENDOR))
        from mimvox_normalizer.language import Language
        from mimvox_normalizer.light import Normox
        from mimvox_normalizer.text import Reader

        path = _model(lang)
        if lang in MODELS and path is None:
            raise FileNotFoundError("no folder for Normox's models")
        model = Normox.load(path) if lang in MODELS else None
        _readers[lang] = Reader(Language(lang, LANGUAGES), model, model and model.letters)
    return _readers[lang]


def _glued(tokens: list[re.Match[str]], i: int) -> bool:
    return tokens[i - 1].end() == tokens[i].start()


def _changes(line: str, said: str) -> Iterator[_Change]:
    """What to replace in ``line`` to get ``said``, as whole words."""
    old, new = (list(_TOKEN.finditer(text.translate(_APOSTROPHES))) for text in (line, said))
    # The same end first, else the dot of an abbreviation is matched with the full stop of the sentence.
    pairs = enumerate(zip(reversed(old), reversed(new), strict=False))
    end = next((i for i, (a, b) in pairs if a[0] != b[0]), min(len(old), len(new)))
    texts = [[m[0] for m in tokens[: len(tokens) - end]] for tokens in (old, new)]
    matcher = SequenceMatcher(None, *texts, autojunk=False)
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


def unsure(text: str, lang: str) -> list[dict[str, Any]]:
    """The changes in ``text`` that Normox is not sure of, each with up to _AROUND characters of its line on either
    side; fewer only where the line begins or ends."""
    out: list[dict[str, Any]] = []
    for line in filter(None, text.splitlines()):
        at = 0
        for p in pieces(line, lang):
            was = p.text if p.was is None else p.was
            end = at + len(was)
            if not p.sure:
                around = {"before": line[max(0, at - _AROUND) : at], "was": was, "after": line[end : end + _AROUND]}
                out.append({**around, "said": p.text, "others": list(p.others)})
            at = end
    return out


def _picked(text: str, picks: list[dict[str, str]]) -> dict[tuple[int, int], str]:
    """Where in ``text`` the picks for places of ``unsure`` belong."""
    spans: dict[tuple[int, int], str] = {}
    for pick in picks:
        before, was, after, said = (pick[k] for k in _PLACE)
        whole, at = before + was + after, -1
        while (at := text.find(whole, at + 1)) >= 0:
            end = at + len(whole)
            starts = len(before) >= _AROUND or at == 0 or text[at - 1] == "\n"
            ends = len(after) >= _AROUND or end == len(text) or text[end] == "\n"
            if starts and ends:
                spans[at + len(before), end - len(after)] = said
    return spans


def picks_for(texts: list[str], picks: list[dict[str, str]]) -> list[dict[str, str]]:
    """The picks for places in ``texts``: each paragraph is then searched for these only."""
    return [p for p in picks if any(p["before"] + p["was"] + p["after"] in text for text in texts)]


def _with_picks(text: str, lang: str, spans: dict[tuple[int, int], str]) -> str:
    """Normox reads the text as it is, so a pick changes its own place and no other number."""
    out, at, left = [], 0, dict(spans)
    for p in pieces(text, lang):
        end = at + len(p.text if p.was is None else p.was)
        out.append(left.pop((at, end), p.text) if p.was is not None else p.text)
        at = end
    if not left:
        return "".join(out)
    # Beside other words, as in a line cut for two voices, Normox changes another stretch: the pick goes in first.
    out, at = [], 0
    for (start, end), said in sorted(spans.items()):
        if start >= at:
            out += [text[at:start], said]
            at = end
    return "".join(p.text for p in pieces("".join([*out, text[at:]]), lang))


def readings(params: dict[str, Any]) -> list[dict[str, str]] | None:
    """The ``readings`` of a request, None without them."""
    raw = params.get("readings")
    if raw is None:
        return None
    if not isinstance(raw, list) or len(raw) > _READINGS_MAX:
        raise EngineError("bad_request", f"'readings' must be a list of at most {_READINGS_MAX}")
    for r in raw:
        if not isinstance(r, dict) or not all(isinstance(r.get(k), str) for k in _PLACE):
            raise EngineError("bad_request", 'a reading must be {"before", "was", "after", "said"}, all strings')
        if not r["was"] or not r["said"].strip():
            raise EngineError("bad_request", "a reading's 'was' and 'said' must not be empty")
    return [{k: r[k] for k in _PLACE} for r in raw]


def _in_part(spans: dict[tuple[int, int], str], where: dict[int, int]) -> dict[tuple[int, int], str]:
    """The places of a paragraph that one of its parts has whole; ``where`` is one of ``cast.origins``."""
    out: dict[tuple[int, int], str] = {}
    for (a, b), said in spans.items():
        start = where.get(a)
        if start is not None and all(where.get(at) == start + at - a for at in range(a, b)):
            out[start, start + b - a] = said
    return out


def read(
    text: str,
    lang: str,
    picks: list[dict[str, str]] | None = None,
    within: str | None = None,
    where: dict[int, int] | None = None,
) -> str:
    """The text to speak, with ``picks`` for the places Normox is not sure of. For a part of a paragraph ``within`` is
    the paragraph and ``where`` its characters in the part. Without Normox, or when it fails, ``text``: the voice
    models have rules of their own."""
    if lang not in languages():
        return text
    try:
        if picks:
            spans = _picked(text if within is None else within, picks)
            if where is not None:
                spans = _in_part(spans, where)
            if spans:
                return _with_picks(text, lang, spans)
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


async def ask[T](ctx: Context, how: Callable[[str, str], T], params: dict[str, Any]) -> T:
    text, lang = params.get("text"), params.get("language")
    if not isinstance(text, str) or not isinstance(lang, str):
        raise EngineError("bad_request", "'text' and 'language' must be strings")
    lang = lang.lower()
    if lang not in languages():
        raise EngineError("bad_request", t("normox.no_language"), f"Normox does not read {lang!r}")
    await prepare(ctx, lang)
    try:
        return await aio.run_io(how, text, lang)
    except Exception as error:
        log.exception("Normox could not read a text in %s", lang)
        raise EngineError("internal", t("normox.failed")) from error


@method("text.normox")
async def text_normox(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    return {"pieces": [_answer(p) for p in await ask(ctx, pieces, params)]}


@method("normox.prepare")
async def normox_prepare(ctx: Context, params: dict[str, Any]) -> dict[str, Any]:
    lang = params.get("language")
    if not isinstance(lang, str):
        raise EngineError("bad_request", "'language' must be a string")
    await prepare(ctx, lang.lower())
    return {}
