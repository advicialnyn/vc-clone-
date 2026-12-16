"""An inaudible mark that carries a licence number: it makes narrow bands of the sound a little louder or quieter, in
pairs of 20 ms. It only scales what is there, so pauses stay silent."""

from __future__ import annotations

from functools import cache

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
_STARTS = 16  # alignments tried in full
LEAD_MIN = 1.5  # docs/mark-test.md: the largest lead without a mark, with room to spare
LEAD_MIN_SEARCHED = 2.0  # 80 speeds are 80 chances for a wrong number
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


def _scores(x: np.ndarray, tempo: float) -> np.ndarray:
    """(start in hops, bit): how a block that starts there votes."""
    power = np.add.reduceat(np.abs(_frames(x, tempo)) ** 2, _bands(), axis=1)[:, :-1]
    tiles = np.lib.stride_tricks.sliding_window_view(power, _TILE, axis=0).sum(2)
    level = np.log(tiles + 1e-5 * tiles.mean(0) + 1e-12)
    step = level[:-_TILE] - level[_TILE:]
    step = np.clip(step, -3 * step.std(), 3 * step.std())
    # Speech changes many bands at once, the mark each on its own.
    spread = np.cov(step.T) + 0.05 * step.var() * np.eye(step.shape[1]) + 1e-9 * np.eye(step.shape[1])
    step = np.linalg.solve(spread, step.T).T
    step = np.tanh(step / (step.std(0) + 1e-9)).astype(np.float32)
    step /= step.std() + 1e-9
    bits, signs = _pattern()
    out = np.zeros((max(1, len(step) - _BLOCK + 2 * _TILE), marknumber.BITS), np.float32)
    for pair in range(_PAIRS):
        part = step[2 * _TILE * pair :][: len(out)] * signs[pair]
        for bit in range(marknumber.BITS):
            out[: len(part), bit] += part[:, bits[pair] == bit].sum(1)
    return out


def read(x: np.ndarray, tempo: float = 1.0) -> tuple[int, float]:
    """The likeliest number in the mono 16 kHz ``x`` and its lead over the next one, in standard deviations of chance:
    any sound gives some number, only a lead makes it true."""
    x = np.pad(x, (0, max(0, 2 * SR - len(x))))
    scores = _scores(x, tempo)
    total = np.zeros(marknumber.COUNT, np.float32)
    blocks = 0.0
    for at in range(0, max(1, len(scores) - _BLOCK + 1), _TOGETHER * _BLOCK):
        piece = scores[at : at + _TOGETHER * _BLOCK]
        blocks += len(piece) / _BLOCK
        piece = np.pad(piece, ((0, -len(piece) % _BLOCK), (0, 0))).reshape(-1, _BLOCK, marknumber.BITS).sum(0)
        surest = np.argsort(-np.abs(piece).sum(1))[:_STARTS]
        total += np.max([marknumber.agreement(piece[i]) for i in surest], axis=0)
    total /= np.sqrt(blocks * _pattern()[0].size)
    second, first = sorted(np.argpartition(total, -2)[-2:], key=total.__getitem__)
    return int(first), float(total[first] - total[second])


def find(x: np.ndarray) -> tuple[int | None, float]:
    """The number the mono 16 kHz ``x`` carries, or None, and its lead. Tries other speeds, with and without a change
    of pitch, when there is none at the speed it has: about 40 s of work."""
    number, lead = read(x)
    if lead >= LEAD_MIN:
        return number, lead
    part = x[: _SEARCH_S * SR]
    for tempo in _TEMPOS:
        pitched = resample_poly(part, round(tempo * 200), 200).astype(np.float32)
        for number, lead in (read(part, tempo), read(pitched)):
            if lead >= LEAD_MIN_SEARCHED:
                return number, lead
    return None, 0.0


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
