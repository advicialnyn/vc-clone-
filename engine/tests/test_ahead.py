"""Books and Speak with several blocks of speech made at once."""

import asyncio
from pathlib import Path

import pytest
from mimvox_engine import accent, book, config, tts
from test_book import Backend, Ctx, make, run


@pytest.fixture(autouse=True)
def no_quality_checks(monkeypatch):
    monkeypatch.setattr(book, "QUALITY_CHECKS", False)


@pytest.fixture
def data(tmp_path):
    (tmp_path / "tmp").mkdir()
    return config.DataDir(tmp_path)


def block_of(path):
    """``c0_s1`` of ``c0_s1_tts.wav``."""
    return Path(path).name.rpartition("_")[0]


class Traced(Backend):
    def __init__(self, trace):
        self.trace = trace

    async def synthesize(self, seg, lang, ref, p):
        self.trace.append(f"make {block_of(p.out_path)}")
        out = await super().synthesize(seg, lang, ref, p)
        self.trace.append(f"made {block_of(p.out_path)}")
        return out


def speak(data, backend, texts, on_start=None, zs=None):
    segs = [tts.Segment(text, 100) for text in texts]
    ctx = Ctx()

    async def main():
        args = (ctx, "job", data, backend, "en", "ref.wav", segs, 0.8, "best", "", "", 0.0, None, 1.0, "wav")
        task = asyncio.ensure_future(tts._generate(*args, accent.Choice("own"), zs=zs))
        if on_start:
            on_start(asyncio.get_running_loop(), task)
        await task

    asyncio.run(main())
    return ctx


def slow_use(monkeypatch, trace, blocks, ahead):
    """Every block is used only when as many are made as may wait, and a moment for one too many."""

    async def mark(path):
        used = sum(line.startswith("use") for line in trace)
        async with asyncio.timeout(10):
            while sum(line.startswith("made") for line in trace) < min(blocks, used + 1 + ahead):
                await asyncio.sleep(0)
        for _ in range(20):
            await asyncio.sleep(0)
        trace.append(f"use {block_of(path)}")

    monkeypatch.setattr("mimvox_engine.watermark.mark", mark)


def one_lane(names, ahead=3):
    """One block at a time, ``ahead`` of them waiting while one is used."""
    out = []
    for i, name in enumerate(names):
        out += [f"use {names[i - ahead - 1]}"] * (i > ahead) + [f"make {name}", f"made {name}"]
    return out + [f"use {name}" for name in names[-ahead - 1 :]]


def test_one_lane_speaks_as_before(data, monkeypatch):
    trace = []
    slow_use(monkeypatch, trace, 6, ahead=3)
    ctx = speak(data, Traced(trace), ["One.", "Two.", "Three.", "Four.", "Five.", "Six."])
    assert trace == one_lane([f"s{i}" for i in range(6)])
    assert [d["index"] for e, d in ctx.events if e == "tts.chunk"] == list(range(6))


def test_one_lane_reads_a_book_as_before(data, monkeypatch):
    trace = []
    slow_use(monkeypatch, trace, 6, ahead=3)
    ctx = run(data, make(data), backend=Traced(trace))
    assert trace == one_lane([f"c{k}_s{i}" for k in range(2) for i in range(3)])
    starts = [(d["chapter"], d["segment"]) for e, d in ctx.events if e == "book.progress"]
    assert starts == [(0, 0), (1, 0), (0, 1), (0, 2), (0, 3), (1, 1), (1, 2), (1, 3)]
