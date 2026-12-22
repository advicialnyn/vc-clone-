"""One track for each person who speaks: Nemotron 3 Diarization finds who speaks when, MossFormer2 separates the parts
where two speak at once. Standalone: the speech worker loads this file by its path."""

import itertools

import numpy as np

SAMPLE_RATE = 48000
MODEL_RATE = 16000
FRAMES_PER_S = 100  # the diarization model's
FRAME = SAMPLE_RATE // FRAMES_PER_S
MIN_TALK_S = 1.0
MIN_OVERLAP_S = 0.2
CONTEXT_S = 1.5
MAX_PIECE_S = 30.0  # 20 s of overlap peaked at 1 GB on the card
FADE_S = 0.03
N_FFT = 2048
MODEL_BINS = int(7500 * N_FFT / SAMPLE_RATE)  # the separation model hears nothing above 8 kHz
TOP_BINS = int(4000 * N_FFT / SAMPLE_RATE)


def find(audio, processor, model, check):
    """``audio`` mono at 16 kHz -> each frame's probability that each person speaks, (frames, people)."""
    import torch

    handle = model.model.register_forward_pre_hook(lambda *_: check())
    try:
        with torch.inference_mode():
            inputs = processor(audio, sampling_rate=MODEL_RATE).to(model.device, dtype=model.dtype)
            return model(**inputs).logits[0].float().sigmoid().cpu().numpy()
    finally:
        handle.remove()


def _runs(mask):
    edges = np.flatnonzero(np.diff(np.r_[0, mask.astype(np.int8), 0]))
    return list(zip(edges[::2].tolist(), edges[1::2].tolist()))


def plan(probs):
    """``(count, owner, overlaps)``: people are numbered as they first speak; ``owner`` is the one person each frame
    belongs to, the nearest in time where nobody was heard; ``overlaps`` are ``(first frame, end, person, person)``,
    where ``owner`` is -1."""
    probs = np.asarray(probs)
    active = probs > 0.5
    who = [k for k in range(active.shape[1]) if active[:, k].sum() >= MIN_TALK_S * FRAMES_PER_S]
    who.sort(key=lambda k: int(np.argmax(active[:, k])))
    if len(who) < 2:
        return 1, np.zeros(len(probs), dtype=np.int64), []
    probs, active = probs[:, who], active[:, who]
    heard = np.flatnonzero(active.any(axis=1))
    frames = np.arange(len(probs))
    after = np.clip(np.searchsorted(heard, frames), 0, len(heard) - 1)
    before = np.clip(after - 1, 0, None)
    near = np.where(frames - heard[before] <= heard[after] - frames, heard[before], heard[after])
    owner = np.argmax(probs, axis=1)[np.where(active.any(axis=1), frames, near)]
    overlaps = []
    for a, b in _runs(active.sum(axis=1) >= 2):
        if b - a < MIN_OVERLAP_S * FRAMES_PER_S:
            owner[a:b] = np.argmax(probs[a:b].sum(axis=0))
            continue
        pieces = int(np.ceil((b - a) / (MAX_PIECE_S * FRAMES_PER_S)))
        cuts = np.linspace(a, b, pieces + 1).astype(int).tolist()
        for lo, hi in itertools.pairwise(cuts):
            first, second = np.argsort(-probs[lo:hi].sum(axis=0))[:2]
            overlaps.append((lo, hi, int(first), int(second)))
        owner[a:b] = -1
    return len(who), owner, overlaps


def _faded(mask, start, stop):
    """The per-sample weight of a per-frame mask with ``FADE_S`` ramps, for the samples ``start:stop``. Masks that add
    up to one give weights that do."""
    total = np.r_[0.0, np.cumsum(np.pad(mask, 2, mode="edge"), dtype=np.float64)]
    at = np.arange(start, stop) / FRAME + 2.0
    half = FADE_S * FRAMES_PER_S / 2
    grid = np.arange(len(total))
    return ((np.interp(at + half, grid, total) - np.interp(at - half, grid, total)) / (2 * half)).astype(np.float32)


def _share(mix, voices):
    """``mix`` (channels, n) at 48 kHz divided between the two ``voices`` (2, n) the model heard in it; the two parts
    add up to ``mix``."""
    from scipy.signal import istft, stft

    gains = np.linalg.lstsq(voices.T, mix.T, rcond=None)[0]  # (2, channels)
    whole = stft(mix, SAMPLE_RATE, nperseg=N_FFT, noverlap=N_FFT * 3 // 4)[2]
    heard = stft(voices, SAMPLE_RATE, nperseg=N_FFT, noverlap=N_FFT * 3 // 4)[2]
    power = np.abs(heard) ** 2 + 1e-16
    ratio = power / power.sum(axis=0)
    top = power[:, TOP_BINS:MODEL_BINS].sum(axis=1)
    ratio[:, MODEL_BINS:] = (top / top.sum(axis=0))[:, None]
    low = gains[:, :, None, None] * heard[:, None]
    low[:, :, MODEL_BINS:] = 0
    parts = low + (whole - low.sum(axis=0)) * ratio[:, None]
    size = mix.shape[-1]
    return [
        istft(p, SAMPLE_RATE, nperseg=N_FFT, noverlap=N_FFT * 3 // 4)[1][:, :size].astype(np.float32) for p in parts
    ]


def split(speech, count, owner, overlaps, outs, separate, check, progress):
    """Writes ``count`` tracks shaped like ``speech`` (channels, n at 48 kHz), which add up to it. ``separate``: mono
    samples at 16 kHz -> (2, n)."""
    import soxr

    n = speech.shape[1]
    frames = n // FRAME + 1
    owner = np.pad(owner, (0, max(0, frames - len(owner))), mode="edge")
    step = 60 * SAMPLE_RATE
    for a in range(0, n, step):
        check()
        b = min(a + step, n)
        block = np.array(speech[:, a:b])
        for k in range(count):
            weight = _faded(owner == k, a, b)
            if weight.any():
                outs[k][:, a:b] = block * weight
    context = int(CONTEXT_S * SAMPLE_RATE)
    for i, (first, last, *people) in enumerate(overlaps):
        check()
        a, b = first * FRAME, min(last * FRAME, n)
        lo, hi = max(0, a - context), min(n, b + context)
        mix = np.array(speech[:, lo:hi])
        heard = separate(soxr.resample(mix.mean(axis=0), SAMPLE_RATE, MODEL_RATE).astype(np.float32))
        voices = np.zeros((2, hi - lo), dtype=np.float32)
        for k in (0, 1):
            y = soxr.resample(heard[k], MODEL_RATE, SAMPLE_RATE)[: hi - lo]
            voices[k, : len(y)] = y
        known = np.stack([np.array(outs[p][:, lo:hi]).mean(axis=0) for p in people])
        known[:, a - lo : b - lo] = 0
        match = voices @ known.T
        if match[0, 1] + match[1, 0] > match[0, 0] + match[1, 1]:
            voices = voices[::-1].copy()
        mask = np.zeros(len(owner), dtype=bool)
        mask[first:last] = True
        weight = _faded(mask, lo, hi)
        for person, part in zip(people, _share(mix, voices)):
            outs[person][:, lo:hi] += part * weight
        progress(100.0 * (i + 1) / len(overlaps))
