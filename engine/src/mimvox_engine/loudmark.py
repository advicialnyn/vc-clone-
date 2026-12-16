"""An inaudible mark that carries a licence number: it makes narrow bands of the sound a little louder or quieter, in
pairs of 20 ms. It only scales what is there, so pauses stay silent."""

from __future__ import annotations

import math
from collections import deque
from collections.abc import Callable, Iterator, Sequence
from functools import cache, reduce
from typing import NamedTuple

import numpy as np
from scipy.signal import resample_poly

from . import marknumber

SR = 16000
STRENGTH_DB = 1.0
_HOP = 160
_FRAME = 256
_TILE = 2  # hops
_PAIRS = 48  # in a block, which carries the whole number
_BLOCK = 2 * _TILE * _PAIRS
_TOGETHER = 3  # blocks read at one alignment: every sentence starts a new one
_PIECE = _TOGETHER * _BLOCK
_STARTS = 16  # alignments tried in full
_WINDOWS = (3, 5, 10)  # pieces judged together: 17 s, 29 s and 58 s
_LONG = 100  # and 10 minutes, for a mark that is hard to hear
_STRETCH = 20  # pieces in memory at once
# docs/mark-test.md: the most an unmarked or a wrongly read window had was a height of 4.9 and a lead of 1.2.
HEIGHT_MIN = 6.0
LEAD_MIN = 1.8
LEAD_MIN_SEARCHED = 2.0  # up to 240 tries for a file
_SEARCH_S = 60
_TEMPOS = [1 + sign * i / 200 for i in range(1, 21) for sign in (1, -1)]


@cache
def _bands() -> np.ndarray:
    edges = [300.0]
    while edges[-1] < 7200:
        edges.append(edges[-1] + max(50, edges[-1] * 0.03))
    return np.unique(np.round(np.array(edges) * _FRAME / SR).astype(int))


@cache
def _pattern() -> tuple[np.ndarray, np.ndarray]:
    """For every (pair, band): which bit it carries, and with which sign."""
    rng = np.random.RandomState(20261216)  # its stream never changes between numpy versions, a Generator's may
    shape = (_PAIRS, len(_bands()) - 1)
    size = shape[0] * shape[1]
    bits = np.concatenate([rng.permutation(marknumber.BITS) for _ in range(size // marknumber.BITS + 1)])[:size]
    return bits.reshape(shape), rng.choice(np.array([-1, 1], dtype=np.float32), shape)


_CELLS = _pattern()[0].size
_WINDOW = np.sqrt(np.hanning(_FRAME + 1)[:-1]).astype(np.float32)


def _frames(x: np.ndarray, tempo: float = 1.0) -> np.ndarray:
    x = np.pad(x, (_FRAME // 2, 2 * _FRAME))
    hop = _HOP / tempo
    at = np.round(np.arange(int((len(x) - _FRAME) / hop)) * hop).astype(int)[:, None] + np.arange(_FRAME)
    return np.fft.rfft(x[at] * _WINDOW, axis=1).astype(np.complex64)


def _joined(spectra: np.ndarray, length: int) -> np.ndarray:
    frames = np.fft.irfft(spectra, _FRAME, axis=1) * _WINDOW
    out, weight = np.zeros((2, len(frames) * _HOP + _FRAME))
    for i, frame in enumerate(frames):
        out[i * _HOP : i * _HOP + _FRAME] += frame
        weight[i * _HOP : i * _HOP + _FRAME] += _WINDOW**2
    out /= np.maximum(weight, 1e-3)
    return out[_FRAME // 2 : _FRAME // 2 + length].astype(np.float32)


def mark(x: np.ndarray, number: int, strength_db: float = STRENGTH_DB) -> np.ndarray:
    """What to add to the mono 16 kHz ``x``."""
    bits, signs = _pattern()
    louder = marknumber.signs(number)[bits] * signs
    spectra = _frames(x)
    t = np.arange(len(spectra))
    first = np.where(t // _TILE % 2 == 0, 1, -1)[:, None]
    db = louder[t // (2 * _TILE) % _PAIRS] * first * strength_db / 2
    edges = _bands()
    gain = np.zeros(spectra.shape, np.float32)
    gain[:, edges[0] : edges[-1]] = np.repeat(10 ** (db / 20) - 1, np.diff(edges), axis=1)
    return _joined(spectra * gain, len(x))


def _steps(x: np.ndarray, tempo: float) -> np.ndarray:
    """(hop, band): how much louder a tile is than the next one, freed of what speech does to many bands at once."""
    power = np.add.reduceat(np.abs(_frames(x, tempo)) ** 2, _bands(), axis=1)[:, :-1]
    tiles = np.lib.stride_tricks.sliding_window_view(power, _TILE, axis=0).sum(2)
    level = np.log(tiles + 1e-5 * tiles.mean(0) + 1e-12)
    step = level[:-_TILE] - level[_TILE:]
    step = np.clip(step, -3 * step.std(), 3 * step.std())
    spread = np.cov(step.T) + 0.05 * step.var() * np.eye(step.shape[1]) + 1e-9 * np.eye(step.shape[1])
    step = np.linalg.solve(spread, step.T).T
    step = np.tanh(step / (step.std(0) + 1e-9)).astype(np.float32)
    return step / (step.std() + 1e-9)


@cache
def _votes() -> np.ndarray:
    """(pair, band, bit): the pattern as a matrix."""
    bits, signs = _pattern()
    return np.eye(marknumber.BITS, dtype=np.float32)[bits] * signs[:, :, None]


class _Piece:
    """Up to ``_TOGETHER`` blocks, read at one alignment."""

    def __init__(self, steps: np.ndarray, scores: np.ndarray) -> None:
        """``scores``: (start, bit), how a block that starts there votes; ``steps`` from the same start on."""
        self.blocks = len(scores) / _BLOCK
        self._steps, self._starts = steps, len(scores)
        self._bits = np.pad(scores, ((0, -len(scores) % _BLOCK), (0, 0))).reshape(-1, _BLOCK, marknumber.BITS).sum(0)
        surest = np.argsort(-np.abs(self._bits).sum(1))[:_STARTS]
        self.fit = reduce(np.maximum, (marknumber.agreement(self._bits[i]) for i in surest))
        self.mean = float(self.fit.mean())

    def support(self, number: int) -> float:
        """How much more than any number it says ``number``, in standard deviations of chance."""
        fit = float((self._bits @ marknumber.signs(number)).max())
        return (fit - self.mean) / np.sqrt(self.blocks * _CELLS)

    def cells(self, number: int) -> tuple[int, np.ndarray]:
        """How many blocks it has at the alignment ``number`` fits best, and the sum of their (pair, band) cells."""
        first = int((self._bits @ marknumber.signs(number)).argmax())
        starts = np.arange(first, self._starts, _BLOCK)
        return len(starts), self._steps[starts[:, None] + 2 * _TILE * np.arange(_PAIRS)].sum(0)


def _pieces(x: np.ndarray, tempo: float, starts: int | None = None) -> Iterator[_Piece]:
    """``starts``: how many hops a block may start in, when the rest of ``x`` belongs to the next stretch."""
    steps = _steps(np.pad(x, (0, max(0, 2 * SR - len(x)))), tempo)
    scores = np.zeros((max(1, len(steps) - _BLOCK + 2 * _TILE), marknumber.BITS), np.float32)
    for pair, votes in enumerate(_votes()):
        part = steps[2 * _TILE * pair :][: len(scores)]
        scores[: len(part)] += part @ votes
    scores = scores[:starts]
    steps = np.pad(steps, ((0, _BLOCK), (0, 0)))
    for at in range(0, max(1, len(scores) - _BLOCK + 1), _PIECE):
        yield _Piece(steps[at : at + _PIECE + _BLOCK], scores[at : at + _PIECE])


class Reading(NamedTuple):
    """The likeliest number, and in standard deviations of chance how far it is above the average number (is there a
    mark?) and above the next one (is it this number?)."""

    number: int
    height: float
    lead: float

    def sure(self, lead_min: float | None = None) -> bool:
        return self.height >= HEIGHT_MIN and self.lead >= (LEAD_MIN if lead_min is None else lead_min)


def _judge(pieces: Sequence[_Piece], fit: np.ndarray) -> Reading:
    """``fit``: the sum of the pieces' own."""
    second, first = sorted(np.argpartition(fit, -2)[-2:], key=fit.__getitem__)
    signs = np.tensordot(_votes(), marknumber.signs(int(first)), 1)
    found = [p.cells(int(first)) for p in pieces]
    blocks, cells = sum(n for n, _ in found), np.sum([c for _, c in found], axis=0)
    # Sound that repeats with the blocks (a beat of 125 a minute) adds up like a mark, but in cells no number explains.
    rest = cells - (cells * signs).mean() * signs
    chance = math.sqrt(sum(p.blocks for p in pieces) * _CELLS * max(1.0, float((rest**2).mean()) / blocks))
    height, lead = float(fit[first] - fit.mean()) / chance, float(fit[first] - fit[second]) / chance
    return Reading(int(first), height, lead)


def read(x: np.ndarray, tempo: float = 1.0) -> Reading:
    """The mono 16 kHz ``x`` as one window: any sound gives some number, only :meth:`Reading.sure` makes it true."""
    pieces = list(_pieces(x, tempo))
    return _judge(pieces, sum(p.fit for p in pieces))


class Mark(NamedTuple):
    number: int
    start: float  # seconds, mostly right to a piece (6 s)
    end: float


class _Speed(NamedTuple):
    tempo: float = 1.0
    pitched: bool = False

    def pieces(self, x: np.ndarray, starts: int | None = None) -> Iterator[_Piece]:
        if self.pitched:
            return _pieces(resample_poly(x, round(self.tempo * 200), 200).astype(np.float32), 1.0, starts)
        return _pieces(x, self.tempo, starts)

    def read(self, x: np.ndarray) -> Reading:
        pieces = list(self.pieces(x))
        return _judge(pieces, sum(p.fit for p in pieces))


Sound = Callable[[float, float], np.ndarray]  # (start, length) in seconds: mono, 16 kHz, shorter at the end
Tick = Callable[[str, float], None]  # (stage, 0 to 1), about every second of work; an exception it raises ends the work


def _where(number: int, pieces: Sequence[_Piece]) -> tuple[int, int]:
    """The run of ``pieces`` that says ``number``: first and after the last."""
    support = np.array([p.support(number) for p in pieces])
    first, last = 0, len(pieces)
    for _ in range(5):
        sums = np.concatenate([[0], np.cumsum(support - support[first:last].mean() / 2)])
        gain = np.triu(sums[None, :] - sums[:, None])
        now = divmod(int(gain.argmax()), len(sums))
        if now == (first, last) or now[0] >= now[1]:
            break
        first, last = now
    return first, last


def _listen(sound: Sound, seconds: float, speed: _Speed, tick: Tick) -> list[Mark]:
    """All of ``sound`` at one speed, a stretch at a time."""
    hits: list[tuple[int, int, int]] = []
    recent: deque[_Piece] = deque(maxlen=_LONG)
    fits: deque[np.ndarray] = deque(maxlen=_WINDOWS[-1])
    long = [np.zeros(marknumber.COUNT, np.float32), np.zeros(marknumber.COUNT, np.float32)]
    counts = [0, 0]

    def judge(size: int, fit: np.ndarray) -> None:
        window = list(recent)[-size:]
        found = _judge(window, fit)
        if found.sure():
            first, last = _where(found.number, window)
            if size > _WINDOWS[-1] and any(b > at - size for _, _, b in hits):
                return  # marks heard in short windows have better places than the sum of them all
            hits.append((found.number, at - size + first, at - size + last))

    hop = _HOP / SR / speed.tempo
    at = 0
    for stretch in range(max(1, math.ceil(seconds / (_STRETCH * _PIECE * hop)))):
        start = stretch * _STRETCH * _PIECE * hop
        x = sound(start, (_STRETCH * _PIECE + _BLOCK) * hop + 3 * _FRAME / SR)
        if stretch and len(x) < (_BLOCK + _PIECE // _TOGETHER) * hop * SR:
            break
        for piece in speed.pieces(x, _STRETCH * _PIECE):
            tick("read", min(1.0, at * _PIECE * hop / max(seconds, 1e-3)))
            at += 1
            recent.append(piece)
            fit = piece.fit
            fits.append(fit)
            del piece.fit  # 4 MB
            for size in _WINDOWS:
                if len(fits) >= size:
                    judge(size, sum(list(fits)[-size:]))
            for i in (0, 1):
                if i == 0 or at > _LONG // 2:
                    long[i] += fit
                    counts[i] += 1
                if counts[i] == _LONG:
                    judge(_LONG, long[i])
                    long[i][:], counts[i] = 0, 0
    if counts[fullest := int(np.argmax(counts))]:
        judge(counts[fullest], long[fullest])
    return _merged(hits, _PIECE * hop, seconds)


def _merged(hits: list[tuple[int, int, int]], piece_s: float, seconds: float) -> list[Mark]:
    """The finds of one number are one mark until another number, or more than a minute without any, comes between."""
    spans: list[list[int]] = []
    for number, first, last in sorted(hits, key=lambda h: h[1:]):
        same = next((s for s in reversed(spans) if s[0] == number), None)
        between = same and any(s[0] != number and s[2] > same[2] for s in spans)
        if same and first <= same[2] + (0 if between else _WINDOWS[-1]):
            same[2] = max(same[2], last)
        else:
            spans.append([number, first, last])
    block_s = piece_s / _TOGETHER
    return [Mark(n, round(a * piece_s, 1), round(min(b * piece_s + block_s, seconds), 1)) for n, a, b in spans]


def _speed_of(sound: Sound, seconds: float, tick: Tick) -> _Speed | None:
    """The speed at which a minute at the start, the middle or the end of ``sound`` is surely marked."""
    last = seconds - _SEARCH_S
    places = (0.0, last / 2, last) if last > _SEARCH_S else (0.0,)
    speeds = [_Speed(tempo, pitched) for tempo in _TEMPOS for pitched in (False, True)]
    for i, place in enumerate(places):
        x = sound(place, _SEARCH_S)
        for k, speed in enumerate(speeds):
            tick("search", (i + k / len(speeds)) / len(places))
            if len(x) and speed.read(x).sure(LEAD_MIN_SEARCHED):
                near = [_Speed(speed.tempo + d / 200, speed.pitched) for d in (-1, 0, 1)]
                return max(near, key=lambda s: s.read(x).height)
    return None


def find(sound: Sound, seconds: float, tick: Tick = lambda stage, done: None) -> list[Mark]:
    """Every number ``sound`` surely carries and where. Only when there is none at the speed it has are others tried,
    with and without a change of pitch."""
    marks = _listen(sound, seconds, _Speed(), tick)
    if not marks and (speed := _speed_of(sound, seconds, tick)):
        marks = _listen(sound, seconds, speed, tick)
    return marks


def _mono(x: np.ndarray) -> np.ndarray:
    """The channels' mean, or the louder channel when they nearly cancel (one of them inverted)."""
    mix, rms = x.mean(1), np.sqrt((x**2).mean(0))
    return x[:, rms.argmax()] if np.sqrt((mix**2).mean()) < 0.1 * rms.max() else mix


def add(x: np.ndarray, rate: int, number: int, strength_db: float = STRENGTH_DB) -> np.ndarray:
    """``x`` (samples, or samples by channels) with the mark. Only the mark is resampled, so ``x`` loses nothing."""
    if not np.issubdtype(x.dtype, np.floating) or not np.isfinite(x).all():
        raise ValueError("the samples must be finite floating point numbers")
    mono = x if x.ndim == 1 else _mono(x)
    base = np.gcd(rate, SR)
    low = resample_poly(mono, SR // base, rate // base).astype(np.float32)
    extra = resample_poly(mark(low, number, strength_db), rate // base, SR // base)[: len(x)]
    extra = np.pad(extra, (0, len(x) - len(extra))).astype(x.dtype)
    return np.clip(x + (extra if x.ndim == 1 else extra[:, None]), -1, 1)
