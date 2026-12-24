import asyncio
import importlib.util
import itertools
import json
import re
import threading
import time
import types
from functools import partial
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import accent, book, config, licence, loudmark, media, narration, watermark
from mimvox_engine import audio_util as au
from mimvox_engine.backends import TtsBackend
from mimvox_engine.registry import EngineError
from mimvox_engine.workerproc import WorkerError

TEXT = ("The quick brown fox jumps over the lazy dog. " * 3 + "\n\n") * 3


class Crash(BaseException):
    pass


class Backend(TtsBackend):
    def count_tokens(self, s):
        return max(1, len(s) // 4)

    async def synthesize(self, seg, lang, ref, p):
        sr = 24000
        t = np.arange(int(sr * 0.4)) / sr
        x = 0.3 * np.sin(2 * np.pi * 180 * t) * (1 + 0.3 * np.sin(2 * np.pi * 3 * t))
        await asyncio.sleep(0)
        sf.write(p.out_path, x.astype(np.float32), sr)
        return p.out_path


class Ctx:
    def __init__(self, data_dir=""):
        self.data_dir = data_dir
        self.events = []

    def emit(self, event, data, job=None):
        self.events.append((event, data))

    def names(self, *wanted):
        return [e for e, _ in self.events if e in wanted]

    def chapters(self):
        return [d["index"] for e, d in self.events if e == "book.chapter"]


@pytest.fixture(autouse=True)
def no_quality_checks(monkeypatch):
    monkeypatch.setattr(book, "QUALITY_CHECKS", False)


@pytest.fixture
def data(tmp_path):
    (tmp_path / "tmp").mkdir(parents=True)
    return config.DataDir(tmp_path)


def make(data, read_titles=False):
    settings = {"voice_id": "v", "language": "en", "read_titles": read_titles, "output_format": "wav", "m4b": False}
    chapters = [{"title": f"Chapter {i + 1}", "text": TEXT, "words": 30} for i in range(2)]
    return book._create(data, "Test Book", None, None, chapters, settings)["id"]


def voice(backend=None):
    return book._Voice(
        backend or Backend(),
        "en",
        "",
        "",
        "",
        0.0,
        None,
        accent.Choice("own", "auto", None),
        None,
        0.0,
        0.8,
        "fast",
        1.0,
        "wav",
        {},
    )


def run(data, bid, on_start=None, backend=None):
    """Runs the book job to its end; a ``Crash`` raised inside it is caught and recorded."""
    ctx = Ctx()

    async def main():
        job = f"job{time.time_ns()}"
        book._RUNNING[bid] = job
        task = asyncio.ensure_future(book._run(ctx, job, data, bid, {"narrator": voice(backend)}))
        if on_start:
            on_start(asyncio.get_running_loop(), task)
        try:
            await task
        except Crash:
            ctx.events.append(("crash", {}))

    asyncio.run(main())
    return ctx


def read_json(path):
    return json.loads(Path(path).read_text(encoding="utf-8"))


def chapters_on_disk(data, bid):
    b, st = book._load(data, bid)
    out = []
    for c, cs in zip(b["chapters"], st["chapters"]):
        f = Path(b["folder"]) / (c["file"] + ".wav")
        out.append((cs["status"], cs.get("segment"), cs.get("segments"), f.is_file()))
    return st["status"], out


def pause(task, bid, done=None):
    book._STOP[bid] = "pause"
    task.cancel()
    if done is not None:
        done.set()


def assert_finished(data, bid):
    status, chs = chapters_on_disk(data, bid)
    assert status == "done"
    assert all(s == "done" and file for s, _, _, file in chs)
    _, st = book._load(data, bid)
    assert all(Path(cs["segments_path"]).is_file() for cs in st["chapters"])


def test_reads_a_book(data):
    bid = make(data, read_titles=True)
    ctx = run(data, bid)
    assert ctx.names("book.done", "book.paused", "book.error") == ["book.done"]
    assert ctx.chapters() == [0, 1]
    assert_finished(data, bid)
    b, st = book._load(data, bid)
    cs = st["chapters"][0]
    doc = read_json(cs["segments_path"])
    assert doc["path"] == cs["path"] and doc["chapter"] == 0 and doc["title"] == "Chapter 1"
    rows = doc["segments"]
    assert len(rows) == cs["segments"]
    assert rows[0] == {**rows[0], "kind": "title", "text": "Chapter 1", "start": narration.LEAD_MS / 1000}
    assert all("kind" not in r for r in rows[1:])
    assert all(a["end"] <= b["start"] for a, b in itertools.pairwise(rows))
    assert all(r["start"] < r["end"] <= doc["duration_s"] for r in rows)
    w, sr = sf.read(cs["path"])
    assert abs(len(w) / sr - doc["duration_s"]) < 1e-3
    assert book._chapter_rows(b, st)[1]["segments_path"] == st["chapters"][1]["segments_path"]


@pytest.mark.parametrize("name", ["omnivoice", "chatterbox"])
def test_every_segment_is_watermarked_and_every_chapter_tagged(data, marked, monkeypatch, name):
    monkeypatch.setattr(Backend, "name", name)
    bid = make(data)
    run(data, bid)
    _, st = book._load(data, bid)
    assert len(marked) == sum(cs["segments"] for cs in st["chapters"])
    for cs in st["chapters"]:
        with sf.SoundFile(cs["path"]) as f:
            assert f.comment == au.AI_TAG


class ShortOfRam(Backend):
    """Refuses the first ``fails`` segments the way the OmniVoice backend passes on the CPU worker's RAM check."""

    def __init__(self, permanent, fails):
        self.permanent, self.fails, self.calls = permanent, fails, 0

    async def synthesize(self, seg, lang, ref, p):
        self.calls += 1
        if self.calls <= self.fails:
            msg = "not enough memory (RAM) for speech on the processor" if self.permanent else "not enough free memory"
            try:
                raise WorkerError("no_memory", msg, permanent=self.permanent)
            except WorkerError as exc:
                raise EngineError("no_memory", f"OmniVoice: {msg}") from exc
        return await super().synthesize(seg, lang, ref, p)


def test_too_little_ram_in_all_ends_the_book_at_once(data, monkeypatch):
    monkeypatch.setattr(book, "MEMORY_RETRY_WAIT_S", (0.0,) * 4)
    bid = make(data)
    backend = ShortOfRam(permanent=True, fails=10**6)
    ctx = run(data, bid, backend=backend)
    assert ctx.names("book.done", "book.paused", "book.error") == ["book.error"]
    err = next(d for e, d in ctx.events if e == "book.error")
    assert err["code"] == "no_memory" and "for speech on the processor" in err["message"]
    assert not [d for e, d in ctx.events if e == "book.progress" and d.get("stage") == "memory"]
    assert backend.calls == 1
    assert book._load(data, bid)[1]["error"]["code"] == "no_memory"


def test_a_full_ram_still_waits_in_the_memory_stage(data, monkeypatch):
    monkeypatch.setattr(book, "MEMORY_RETRY_WAIT_S", (0.0,) * 4)
    bid = make(data)
    ctx = run(data, bid, backend=ShortOfRam(permanent=False, fails=1))
    assert [d for e, d in ctx.events if e == "book.progress" and d.get("stage") == "memory"]
    assert ctx.names("book.done", "book.paused", "book.error") == ["book.done"]
    assert_finished(data, bid)


def test_crash_after_the_last_commit_then_resume_finishes_the_chapter(data, monkeypatch):
    bid = make(data)
    real = book._finish_chapter

    def crash(*args):
        raise Crash

    monkeypatch.setattr(book, "_finish_chapter", crash)
    first = run(data, bid)
    assert first.names("crash") == ["crash"]
    status, chs = chapters_on_disk(data, bid)
    assert status == "running" and chs[0][0] == "partial" and chs[0][1] == chs[0][2] and not chs[0][3]
    assert book.summary(data, *book._load(data, bid))["interrupted"] is True

    monkeypatch.setattr(book, "_finish_chapter", real)
    second = run(data, bid)
    assert second.names("book.done", "book.paused", "book.error") == ["book.done"]
    assert second.chapters() == [0, 1]
    assert_finished(data, bid)


def test_pause_after_the_last_commit_then_resume(data, monkeypatch):
    bid = make(data)
    real = book._commit
    holder = {}

    def commit_then_pause(d, b, st, k, i, *rest):
        out = real(d, b, st, k, i, *rest)
        if k == 0 and i == st["chapters"][0]["segments"] - 1:
            holder["loop"].call_soon_threadsafe(pause, holder["task"], b)
        return out

    monkeypatch.setattr(book, "_commit", commit_then_pause)
    first = run(data, bid, lambda loop, task: holder.update(loop=loop, task=task))
    assert first.names("book.done", "book.paused", "book.error") == ["book.paused"]
    assert first.chapters() == []
    status, chs = chapters_on_disk(data, bid)
    assert status == "paused" and chs[0][0] == "partial" and chs[0][1] == chs[0][2] and not chs[0][3]

    monkeypatch.setattr(book, "_commit", real)
    second = run(data, bid)
    assert second.chapters() == [0, 1]
    assert_finished(data, bid)


def test_pause_while_the_chapter_file_is_written(data, monkeypatch):
    bid = make(data)
    real = book._finish_chapter
    holder, order = {}, []
    cancelled = threading.Event()

    def finish_with_pause(d, b, bk, st, k, fmt):
        if k == 0:
            holder["loop"].call_soon_threadsafe(pause, holder["task"], b, cancelled)
            assert cancelled.wait(10)
        out = real(d, b, bk, st, k, fmt)
        order.append("finished")
        return out

    monkeypatch.setattr(book, "_finish_chapter", finish_with_pause)
    first = run(data, bid, lambda loop, task: holder.update(loop=loop, task=task))
    order += first.names("book.chapter", "book.paused")
    assert order == ["finished", "book.chapter", "book.paused"]
    status, chs = chapters_on_disk(data, bid)
    assert status == "paused" and chs[0][0] == "done" and chs[0][3] and chs[1][0] != "done"

    monkeypatch.setattr(book, "_finish_chapter", real)
    second = run(data, bid)
    assert second.chapters() == [1]
    assert_finished(data, bid)


def test_pause_while_a_segment_is_committed(data, monkeypatch):
    bid = make(data)
    real = book._commit
    holder, order = {}, []
    cancelled = threading.Event()

    def commit_with_pause(d, b, st, k, i, *rest):
        if k == 0 and i == 1:
            holder["loop"].call_soon_threadsafe(pause, holder["task"], b, cancelled)
            assert cancelled.wait(10)
        out = real(d, b, st, k, i, *rest)
        if k == 0 and i == 1:
            order.append("committed")
        return out

    monkeypatch.setattr(book, "_commit", commit_with_pause)
    first = run(data, bid, lambda loop, task: holder.update(loop=loop, task=task))
    order += first.names("book.paused")
    assert order == ["committed", "book.paused"]
    _, chs = chapters_on_disk(data, bid)
    assert chs[0][:2] == ("partial", 2)

    monkeypatch.setattr(book, "_commit", real)
    run(data, bid)
    assert_finished(data, bid)


def test_reread_and_cancel_remove_the_timing_file(data):
    bid = make(data)
    run(data, bid)
    _, st = book._load(data, bid)
    first, second = (cs["segments_path"] for cs in st["chapters"])
    ctx = Ctx(data.root)
    out = asyncio.run(book.book_reread(ctx, {"id": bid, "chapters": [0]}))
    assert out["chapter_list"][0]["segments_path"] is None
    assert not Path(first).exists() and not Path(st["chapters"][0]["path"]).exists()
    assert Path(second).is_file()

    book._write_json(first, {})
    asyncio.run(book.book_cancel(ctx, {"id": bid}))
    assert not Path(first).exists() and Path(second).is_file()
    _, st = book._load(data, bid)
    assert st["status"] == "cancelled" and st["chapters"][1]["status"] == "done"


def commit_chapter(data, bid, state, k, segs, lengths, rng):
    book._write_json(book._segs_path(data, bid, k), {"segments": [list(s) for s in segs]})
    state["chapters"][k].update(status="partial", segments=len(segs))
    for i, (text, pause_ms, kind) in enumerate(segs):
        x = (np.sign(rng.standard_normal(lengths[i])) * 0.3).astype(np.float32)
        stat = {"i": i, "kind": kind, "pause_ms": pause_ms, "chars": len(text), "dur": round(len(x) / book.SR, 3)}
        book._commit(data, bid, state, k, i, x, pause_ms, len(text), 0.1, stat)


def test_segment_timing_matches_the_audio(tmp_path):
    data = types.SimpleNamespace(root=tmp_path, outputs=tmp_path / "outputs")
    bid = "b1"
    bk = {
        "id": bid,
        "title": "T",
        "folder": str(tmp_path / "out"),
        "settings": {"read_titles": True},
        "chapters": [
            {"title": "Chapter One", "text": "x", "file": "01 - One"},
            {"title": "Two", "text": "y", "file": "02 - Two"},
        ],
    }
    (tmp_path / "books" / bid / "work").mkdir(parents=True)
    state = book._new_state(bk)
    rng = np.random.default_rng(1)
    segs = [
        ("Chapter One.", 1200, "title"),
        ("First sentence here.", 440, "sentence"),
        ("A clause,", 220, "clause"),
        ("Last one.", 700, "end"),
    ]
    commit_chapter(data, bid, state, 0, segs, [30001, 51234, 17777, 40000], rng)
    path = book._finish_chapter(data, bid, bk, state, 0, "wav")

    cs = state["chapters"][0]
    assert Path(cs["segments_path"]) == book._timing_path(data, bid, 0)
    assert not book._segs_path(data, bid, 0).exists()
    doc = read_json(cs["segments_path"])
    assert doc["path"] == str(path) and doc["chapter"] == 0
    assert [r.get("kind") for r in doc["segments"]] == ["title", None, None, None]
    assert [r["text"] for r in doc["segments"]] == ["Chapter One", "First sentence here.", "A clause,", "Last one."]
    assert doc["segments"][0]["start"] == narration.LEAD_MS / 1000

    w, sr = sf.read(path)
    assert sr == book.SR and abs(len(w) / sr - doc["duration_s"]) < 1e-3
    ms = sr // 1000 + 1
    edges = [0] + [x for r in doc["segments"] for x in (round(r["start"] * sr), round(r["end"] * sr))] + [len(w)]
    for j in range(0, len(edges), 2):
        a, b = edges[j], edges[j + 1]
        assert not np.any(w[a + (ms if j else 0) : max(a, b - ms)]), ("silence expected", j)
    for j in range(1, len(edges) - 1, 2):
        a, b = edges[j], edges[j + 1]
        assert np.all(w[a + ms : b - ms] != 0), ("speech expected", j)
        assert w[a - ms] == 0 and w[a + ms] != 0 and w[b + ms] == 0 and w[b - ms] != 0

    commit_chapter(
        data,
        bid,
        state,
        1,
        [("A very long", 220, "clause"), ("title.", 1200, "title"), ("Body.", 700, "end")],
        [9000, 9000, 9000],
        rng,
    )
    book._finish_chapter(data, bid, bk, state, 1, "wav")
    doc = read_json(state["chapters"][1]["segments_path"])
    assert [r.get("kind") for r in doc["segments"]] == ["title", "title", None]
    assert doc["segments"][0]["text"] == "A very long"


def test_timeline_needs_every_stat():
    assert book.timeline([["a", 440, "end"]], [], 3.0) is None
    assert book.timeline([["a", 440, "end"]], [{"i": 0, "at": 1.6, "dur": 1.0}], 3.0) == [
        {"text": "a", "start": 1.6, "end": 2.6}
    ]
    assert book.timeline([["a", 440, "end"]], [{"i": 0, "at": 1.6, "dur": 9.0}], 3.0)[0]["end"] == 3.0


@pytest.fixture
def starts(monkeypatch):
    calls = []

    async def fake_voice(ctx, data, st):
        await asyncio.sleep(0)
        return voice()

    def fake_start(ctx, data, bid, v):
        job = f"job{len(calls) + 1}"
        calls.append(bid)
        book._RUNNING[bid] = job
        return job

    monkeypatch.setattr(book.tts, "speech_language", lambda params, key="language": ("en", Backend()))
    monkeypatch.setattr(book, "_voice", fake_voice)
    monkeypatch.setattr(book, "_start", fake_start)
    yield calls
    book._RUNNING.clear()


def start(data, ref=None, n=2, **params):
    chapters = [{"title": f"Chapter {i + 1}", "text": TEXT} for i in range(n)]
    p = {"title": "Test Book", "voice_id": "v", "language": "en", "chapters": chapters, **params}
    if ref is not None:
        p["ref"] = ref
    return asyncio.run(book.book_start(Ctx(data.root), p))


def books(data):
    return asyncio.run(book.book_list(Ctx(data.root), {}))["books"]


def set_status(data, bid, status):
    _, st = book._load(data, bid)
    st["status"] = status
    book._save_state(data, bid, st)


def test_start_with_a_ref_stores_it(data, starts):
    out = start(data, "pub-1")
    assert out["ref"] == "pub-1" and out["existing"] is False and out["status"] == "running"
    assert starts == [out["id"]]
    assert read_json(book.book_dir(data, out["id"]) / "book.json")["ref"] == "pub-1"
    assert [b["ref"] for b in books(data)] == ["pub-1"]
    assert asyncio.run(book.book_get(Ctx(data.root), {"id": out["id"]}))["ref"] == "pub-1"


def test_start_without_a_ref_always_creates(data, starts):
    first, second = start(data), start(data)
    assert first["id"] != second["id"] and first["ref"] is None
    assert len(books(data)) == 2 and all(b["ref"] is None for b in books(data))


def test_start_with_the_ref_of_a_running_book_returns_its_job(data, starts):
    first = start(data, "pub-1")
    again = start(data, "pub-1")
    assert again["id"] == first["id"] and again["job"] == first["job"]
    assert again["existing"] is True and again["status"] == "running" and "accent" not in again
    assert starts == [first["id"]] and len(books(data)) == 1


@pytest.mark.parametrize("status", ["paused", "new", "running", "error", "cancelled"])
def test_start_with_the_ref_of_a_stopped_book_resumes_it(data, starts, status):
    first = start(data, "pub-1")
    book._RUNNING.clear()
    set_status(data, first["id"], status)  # "running" without a job: interrupted
    again = start(data, "pub-1", n=1)
    assert again["id"] == first["id"] and again["existing"] is True and again["status"] == "running"
    assert again["job"] == "job2" and starts == [first["id"], first["id"]]
    assert again["chapters"] == 2 and again["accent"] == "own"
    assert len(books(data)) == 1


def test_start_with_the_ref_of_a_finished_book_starts_nothing(data, starts):
    first = start(data, "pub-1")
    book._RUNNING.clear()
    set_status(data, first["id"], "done")
    again = start(data, "pub-1")
    assert again == {
        "id": first["id"],
        "folder": first["folder"],
        "chapters": 2,
        "words": first["words"],
        "ref": "pub-1",
        "licence": None,
        "existing": True,
        "job": None,
        "status": "done",
    }
    assert starts == [first["id"]] and len(books(data)) == 1


def test_start_with_the_ref_of_a_book_that_finishes_during_the_read(data, starts, monkeypatch):
    first = start(data, "pub-1")
    set_status(data, first["id"], "running")
    load, finished = book._load, []

    def load_while_it_finishes(data, bid):
        out = load(data, bid)
        if not finished:
            finished.append(bid)
            _, st = load(data, bid)
            st["status"] = "done"
            book._save_state(data, bid, st)
            book._RUNNING.pop(bid)
        return out

    monkeypatch.setattr(book, "_load", load_while_it_finishes)
    again = start(data, "pub-1")
    assert again["status"] == "done" and again["job"] is None
    assert starts == [first["id"]]


def test_no_start_while_a_book_is_reread(data, monkeypatch):
    bid = make(data)
    entered, go = threading.Event(), threading.Event()
    reread = book._reread

    def slow_reread(*args):
        entered.set()
        go.wait(5)
        reread(*args)

    async def fake_voice(ctx, data, st):
        return voice()

    monkeypatch.setattr(book, "_reread", slow_reread)
    monkeypatch.setattr(book, "_voice", fake_voice)
    monkeypatch.setattr(book.tts, "start_exclusive", lambda ctx, fn, msg, holder: "job1")
    ctx = Ctx(data.root)

    async def main():
        rereading = asyncio.ensure_future(book.book_reread(ctx, {"id": bid, "chapters": [0]}))
        await asyncio.to_thread(entered.wait, 5)
        try:
            for method in (book.book_resume, book.book_reread):
                with pytest.raises(book.EngineError) as e:
                    await method(ctx, {"id": bid})
                assert e.value.code == "busy"
        finally:
            go.set()
            await rereading
        return await book.book_resume(ctx, {"id": bid})

    try:
        assert asyncio.run(main())["job"] == "job1"
    finally:
        book._RUNNING.clear()


def test_another_ref_with_other_chapters_is_another_book(data, starts):
    first = start(data, "pc-a", n=3)
    book._RUNNING.clear()
    set_status(data, first["id"], "paused")
    taken = start(data, "pc-b", n=1)
    assert taken["id"] != first["id"] and taken["existing"] is False and taken["chapters"] == 1
    assert sorted((b["ref"], b["chapters"]) for b in books(data)) == [("pc-a", 3), ("pc-b", 1)]
    book._RUNNING.clear()
    again = start(data, "pc-a", n=1)
    assert again["id"] == first["id"] and again["chapters"] == 3


def test_the_same_ref_twice_at_once_starts_one_book(data, starts):
    chapters = [{"title": "One", "text": TEXT}]
    p = {"title": "T", "voice_id": "v", "language": "en", "chapters": chapters, "ref": "pub-1"}

    async def both():
        return await asyncio.gather(
            *(book.book_start(Ctx(data.root), dict(p)) for _ in range(2)), return_exceptions=True
        )

    a, b = asyncio.run(both())
    assert isinstance(a, dict) and isinstance(b, book.EngineError) and b.code == "busy"
    assert len(books(data)) == 1 and start(data, "pub-1")["id"] == a["id"]


@pytest.mark.parametrize("ref", ["", "  ", 5, ["x"]])
def test_a_bad_ref_is_refused(data, starts, ref):
    with pytest.raises(book.EngineError) as e:
        start(data, ref)
    assert e.value.code == "bad_request" and books(data) == []


class JobCtx(Ctx):
    runtime: dict = {}  # noqa: RUF012

    def __init__(self, data_dir):
        super().__init__(data_dir)
        self.jobs = []

    def start_job(self, body):
        job = f"job{len(self.jobs) + 1}"
        self.jobs.append(asyncio.ensure_future(body(job)))
        return job


def move_runtime():
    spec = importlib.util.spec_from_file_location(
        "book_move_runtime", Path(__file__).parents[2] / "tools" / "setup" / "move_runtime.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


@pytest.mark.parametrize("same_volume", [True, False], ids=["rename", "copy"])
def test_a_book_of_0_10_5_is_read_again_after_the_data_folder_moved(tmp_path, monkeypatch, same_volume):
    old, new = tmp_path / "old", tmp_path / "new"
    (old / "tmp").mkdir(parents=True)
    data = config.DataDir(old)
    bid = make(data)
    run(data, bid)
    b, st = book._load(data, bid)
    (Path(b["folder"]) / "Test Book.m4b").write_bytes(b"m4b")
    st["m4b"] = str(Path(b["folder"]) / "Test Book.m4b")
    for name, doc in (("book.json", b), ("state.json", st)):  # every path in full, as 0.10.5 wrote them
        book._write_json(book.book_dir(data, bid) / name, doc)

    mv = move_runtime()
    mv.move_files(old, new, resume=False, same_volume=same_volume, force=True)
    (new / mv.MARKER).unlink()
    if old.exists():
        mv.remove_tree(old)

    async def fake_voice(ctx, data, st, voice_id=None):
        return voice()

    monkeypatch.setattr(book, "_voice", fake_voice)
    ctx = JobCtx(str(new))

    async def main():
        again = await book.book_reread(ctx, {"id": bid, "chapters": [0]})
        resumed = await book.book_resume(ctx, {"id": bid})
        await asyncio.gather(*ctx.jobs)
        return again, resumed

    try:
        again, resumed = asyncio.run(main())
    finally:
        book._RUNNING.clear()
    moved = config.DataDir(new)
    b, st = book._load(moved, bid)
    assert again["chapter_list"][0]["path"] is None and again["m4b"] is None
    assert ctx.names("book.done", "book.paused", "book.error") == ["book.done"]
    assert resumed["folder"] == b["folder"] and Path(b["folder"]).parent == new / "outputs" / "books"
    assert st["status"] == "done" and st["m4b"] is None
    assert all(Path(cs[key]).is_file() for cs in st["chapters"] for key in ("path", "segments_path"))
    assert all(Path(cs[key]).is_relative_to(new) for cs in st["chapters"] for key in ("path", "segments_path"))
    assert not (Path(b["folder"]) / "Test Book.m4b").exists()
    assert not old.exists()
    assert str(tmp_path) not in (book.book_dir(moved, bid) / "state.json").read_text(encoding="utf-8")


def chapter_tags(data, bid):
    b, st = book._load(data, bid)
    with sf.SoundFile(Path(b["folder"]) / (b["chapters"][0]["file"] + ".wav")) as f:
        return f.comment, st["chapters"][0]["licence"]


@pytest.mark.parametrize(
    ("before", "after"), [(None, 427193), (427193, None), (427193, 11), (427193, 427193), (None, None)]
)
def test_a_resumed_chapter_keeps_the_licence_its_speech_was_made_under(data, monkeypatch, before, after):
    bid = make(data)
    real = book._finish_chapter

    def crash(*args):
        raise Crash

    licence.load(before)
    monkeypatch.setattr(book, "_finish_chapter", crash)
    assert run(data, bid).names("crash") == ["crash"]
    monkeypatch.setattr(book, "_finish_chapter", real)
    licence.load(after)
    run(data, bid)
    assert chapter_tags(data, bid) == (au.ai_tag(before or 0), licence.read_label(before))


PAIR = "MVX-0000011, MVX-0427193"


@pytest.mark.parametrize(
    ("first", "second", "label"), [(None, 427193, None), (427193, None, None), (427193, 11, PAIR), (11, 427193, PAIR)]
)
def test_a_chapter_made_under_two_licences_names_both_and_is_personal_with_a_personal_part(
    data, monkeypatch, first, second, label
):
    bid = make(data)
    real = book._commit

    def switch(d, b, st, k, i, *rest):
        out = real(d, b, st, k, i, *rest)
        licence.load(second)
        return out

    licence.load(first)
    monkeypatch.setattr(book, "_commit", switch)
    run(data, bid)
    tag = f"AI-generated with Mimvox, licences {label}" if label else au.AI_TAG
    assert chapter_tags(data, bid) == (tag, label)


def test_a_book_finished_under_another_licence_is_licensed_and_exported(data, tmp_path, monkeypatch):
    if not (media.ffmpeg_path() and media.ffprobe_path()):
        pytest.skip("needs ffmpeg")
    monkeypatch.setattr(loudmark, "_TEMPOS", [])
    bid = make(data)
    real = book._commit

    def switch(d, b, st, k, i, *rest):
        out = real(d, b, st, k, i, *rest)
        licence.load(12)
        return out

    licence.load(11)
    monkeypatch.setattr(book, "_commit", switch)
    run(data, bid)
    b, st = book._load(data, bid)
    assert {cs["licence"] for cs in st["chapters"]} == {"MVX-0000011, MVX-0000012", "MVX-0000012"}
    m4b = book._make_m4b(data, bid, b, st)
    tag = "AI-generated with Mimvox, licences MVX-0000011, MVX-0000012"
    for source in (st["chapters"][0]["path"], m4b):
        assert media.own_tag(source) == tag
        out = media.audio_export(
            JobCtx(str(data.root)), {"path": str(source), "format": "flac", "dest": str(tmp_path / "a.flac")}
        )
        assert media.own_tag(out["path"]) == tag
        found = watermark._check(Path(source), threading.Event(), lambda *_: None)
        assert (found["found"], found["readable"], found["licence"]) == (True, False, None)
        assert found["tag"] == "MVX-0000011, MVX-0000012"
    assert media.joined_tag(cs["path"] for cs in st["chapters"]) == tag


def test_a_book_from_before_the_licence_reads_as_personal(data):
    bid = make(data)
    run(data, bid)
    st = book._load(data, bid)[1]
    for cs in st["chapters"]:
        cs.pop("licence")
    assert book._chapters_licences(st) == ()


def test_the_picked_readings_are_spoken_and_the_text_keeps_its_digits(data, monkeypatch):
    def pieces(text, _):
        parts = [p for p in re.split("(3)", text) if p]
        return [book.normox.Piece("THREE", p) if p == "3" else book.normox.Piece(p) for p in parts]

    monkeypatch.setattr(book.normox, "pieces", pieces)
    monkeypatch.setattr(book.normox, "languages", lambda: ["en"])
    text = "From 3 to 7 it was open.\n\nOn day 3 it rained."
    pick = {"before": "From ", "was": "3", "after": " to 7 it was open.", "said": "third"}
    title = {"before": "Part ", "was": "3", "after": "", "said": "the third"}
    settings = {"language": "en", "read_titles": True, "readings": [pick, title]}
    chapters = [{"title": "Part 3", "text": text, "words": 11}]
    bid = book._create(data, "Test", None, None, chapters, {**settings, "voice_id": "v", "output_format": "wav"})["id"]
    b, st = book._load(data, bid)
    segs = book._prepare_chapter(data, bid, 0, b, st, len, read=partial(book.normox.read, lang="en"))
    assert [s[0] for s in segs] == ["Part the third.", "From third to 7 it was open.", "On day THREE it rained."]
    assert book._load(data, bid)[0]["chapters"][0]["text"] == text
    st["chapters"][0].clear()
    off = book._prepare_chapter(data, bid, 0, b, st, len)
    assert [s[0] for s in off] == ["Part 3.", "From 3 to 7 it was open.", "On day 3 it rained."]


def spoken_numbers(monkeypatch):
    def pieces(text, _):
        parts = [p for p in re.split(r"(\d+)", text) if p]
        return [book.normox.Piece(f"<{p}>", p) if p.isdigit() else book.normox.Piece(p) for p in parts]

    monkeypatch.setattr(book.normox, "pieces", pieces)
    monkeypatch.setattr(book.normox, "languages", lambda: ["uk"])


def picks_of(text, *said):
    """A pick for each number of a text, in order; None leaves it to Normox."""
    around, picks = book.normox._AROUND, []
    for par in text.split("\n\n"):
        for m in re.finditer(r"\d+", par):
            before, after = par[max(0, m.start() - around) : m.start()], par[m.end() : m.end() + around]
            picks.append({"before": before, "was": m.group(), "after": after})
    return [{**p, "said": s} for p, s in zip(picks, said, strict=True) if s]


def numbers_book(data, text, picks=()):
    settings = {
        "language": "uk",
        "read_titles": False,
        "readings": list(picks),
        "voice_id": "v",
        "output_format": "wav",
    }
    chapters = [{"title": "Один", "text": text, "words": 9}]
    return book._create(data, "Test", None, None, chapters, settings)["id"]


def prepared(data, bid, roles=None):
    b, st = book._load(data, bid)
    segs = book._prepare_chapter(data, bid, 0, b, st, len, roles, read=partial(book.normox.read, lang="uk"))
    return [s[0] for s in segs]


@pytest.mark.parametrize(
    ("line", "remark", "said", "want"),
    [
        (
            "— Прийду до 7, — тихо сказав він. — А потім поїду до 12.",
            "тихо сказав він",
            (None, "дванадцятої"),
            ["Прийду до <7>,", "тихо сказав він", "А потім поїду до дванадцятої."],
        ),
        ("— О 5-й? — перепитав він. — О 5-й?", "перепитав він", ("А", "Б"), ["О А-й?", "перепитав він", "О Б-й?"]),
        (
            "— До 7? — спитав він. — Ні, до 8. — До 7?",
            "спитав він",
            ("А", None, None),
            ["До А?", "спитав він", "Ні, до <8>. До <7>?"],
        ),
    ],
)
def test_a_pick_reaches_its_place_in_a_line_cut_for_two_voices(data, monkeypatch, line, remark, said, want):
    spoken_numbers(monkeypatch)
    bid = numbers_book(data, line, picks_of(line, *said))
    assert " ".join(prepared(data, bid, {"roles": {"0": "m"}, "remarks": {"0": [remark]}})) == " ".join(want)


def test_a_pick_made_in_a_pause_reaches_what_is_not_spoken_yet(data, monkeypatch):
    spoken_numbers(monkeypatch)
    text = "Було 1. Стало 2.\n\nПотім 3.\n\nІ 4."
    bid = numbers_book(data, text)
    assert prepared(data, bid) == ["Було <1>. Стало <2>.", "Потім <3>.", "І <4>."]

    def pick(*said):
        asyncio.run(book.book_settings(Ctx(data.root), {"id": bid, "readings": picks_of(text, *said)}))
        return prepared(data, bid)

    assert pick("А", None, None, None)[0] == "Було А. Стало <2>.", "nothing is spoken yet"
    st = book._load(data, bid)[1]
    book._commit(data, bid, st, 0, 0, np.zeros(2400, dtype=np.float32), 0, 5, 0.1, {"i": 0})
    before = book._load(data, bid)[1]["chapters"][0]
    assert pick("Я", None, "В", "Г") == ["Було А. Стало <2>.", "Потім В.", "І Г."]
    after = book._load(data, bid)[1]["chapters"][0]
    assert {k: after[k] for k in ("segment", "bytes", "stats")} == {k: before[k] for k in ("segment", "bytes", "stats")}
    assert pick("Я", None, None, "Г") == ["Було А. Стало <2>.", "Потім <3>.", "І Г."]


@pytest.mark.parametrize("first", [True, False])
def test_a_pick_reaches_a_chapter_begun_before_the_titles_were_switched(data, monkeypatch, first):
    spoken_numbers(monkeypatch)
    text = "Було 1.\n\nПотім 3.\n\nІ 4."
    bid = numbers_book(data, text)
    ctx = Ctx(data.root)
    asyncio.run(book.book_settings(ctx, {"id": bid, "read_titles": first}))
    begun = prepared(data, bid)
    assert len(begun) == 3 + first
    st = book._load(data, bid)[1]
    for i in range(1 + first):
        book._commit(data, bid, st, 0, i, np.zeros(2400, dtype=np.float32), 0, 5, 0.1, {"i": i})
    picks = picks_of(text, "А", "В", None)
    asyncio.run(book.book_settings(ctx, {"id": bid, "read_titles": not first, "readings": picks}))
    assert prepared(data, bid) == [*begun[: 1 + first], "Потім В.", "І <4>."]


def test_a_chapter_begun_by_an_older_version_goes_on_with_its_words(data, monkeypatch):
    spoken_numbers(monkeypatch)
    text = "Було 1.\n\nПотім 3."
    bid = numbers_book(data, text)
    prepared(data, bid)
    st = book._load(data, bid)[1]
    book._commit(data, bid, st, 0, 0, np.zeros(2400, dtype=np.float32), 0, 5, 0.1, {"i": 0})
    path = book._segs_path(data, bid, 0)
    path.write_text(
        json.dumps({"segments": json.loads(path.read_text(encoding="utf-8"))["segments"]}), encoding="utf-8"
    )
    asyncio.run(book.book_settings(Ctx(data.root), {"id": bid, "readings": picks_of(text, None, "В")}))
    assert prepared(data, bid) == ["Було <1>.", "Потім <3>."]


def test_readings_are_a_setting_of_the_book(data):
    bid = make(data)
    picks = [{"before": "", "was": "5", "after": "", "said": "five"}]
    asyncio.run(book.book_settings(Ctx(data.root), {"id": bid, "readings": picks}))
    assert book._load(data, bid)[0]["settings"]["readings"] == picks
    asyncio.run(book.book_settings(Ctx(data.root), {"id": bid, "m4b": True}))
    assert book._load(data, bid)[0]["settings"]["readings"] == picks


def test_unsure_places_of_a_chapter_and_its_title(monkeypatch):
    piece = book.normox.Piece

    def pieces(line, _):
        head, digit, tail = line.partition("7")
        return [piece(head), piece("seventh", digit, False, ("seven",)), piece(tail)] if digit else [piece(line)]

    monkeypatch.setattr(book.normox, "pieces", pieces)
    monkeypatch.setattr(book.normox, "languages", lambda: ["en"])
    monkeypatch.setattr(book.normox, "MODELS", {})
    ask = {"text": "It is  7 now.", "language": "en", "title": "Part 7"}
    found = asyncio.run(book.book_unsure(Ctx(), ask))["places"]
    said = {"said": "seventh", "others": ["seven"]}
    assert found == [
        {"before": "Part ", "was": "7", "after": "", **said, "title": True},
        {"before": "It is ", "was": "7", "after": " now.", **said},
    ]
    assert len(asyncio.run(book.book_unsure(Ctx(), {**ask, "text": "Part 7\n\nHello."}))["places"]) == 1


def test_a_title_is_read_as_it_stands_before_its_full_stop_is_added():
    seen = []
    segs = narration.voiced_segments(
        "Part 3", "It rained.", len, read=lambda s: seen.append(s) or s.replace("3", "three")
    )
    assert seen == ["Part 3", "It rained."]
    assert segs[0][0] == "Part three."


def test_the_percentage_of_a_chapter_is_the_part_already_spoken():
    book_ = {"chapters": [{"chars": 100}, {"chars": 100}]}
    half = {"status": "partial", "chars_done": 150, "chars_spoken": 300}
    assert book._totals(book_, {"chapters": [half, {}]})["percent"] == 25.0
    assert book._totals(book_, {"chapters": [{**half, "chars_done": 310}, {}]})["percent"] == 50.0
    # A chapter begun by a version that did not record it.
    assert book._totals(book_, {"chapters": [{"status": "partial", "chars_done": 50}, {}]})["percent"] == 25.0


def of(n, title=None, number=True):
    return {"title": title or f"Part {n}", "text": f"The words of chapter {n}."} | ({"number": n} if number else {})


def begin(data, chapters, **params):
    settings = {"voice_id": "v", "language": "en", "read_titles": False, "output_format": "wav", "m4b": False}
    rows = book._clean_chapters(chapters)
    return book._create(data, "Test Book", None, None, rows, settings, **params)["id"]


def add(data, bid, chapters, **params):
    return asyncio.run(book.book_add(Ctx(data.root), {"id": bid, "chapters": chapters, **params}))


def names(data, bid):
    return [Path(cs["path"]).name for cs in book._load(data, bid)[1]["chapters"]]


@pytest.fixture
def joined(monkeypatch):
    """The chapters of the M4B, by the number in their texts."""

    def order(data, bid):
        b, st = book._load(data, bid)
        text_of = {
            cs["path"]: re.search(r"chapter (\w+)", c["text"])[1] for c, cs in zip(b["chapters"], st["chapters"])
        }
        found = []

        def join(cmd, *_):
            lines = Path(cmd[cmd.index("-i") + 1]).read_text(encoding="utf-8").splitlines()
            names = [text_of[line[6:-1]] for line in lines]
            found.extend(int(name) if name.isdigit() else name for name in names)
            return 1, b""

        monkeypatch.setattr(book, "_ffmpeg_with_progress", join)
        monkeypatch.setattr(book.media, "ffmpeg_path", lambda: "ffmpeg")
        monkeypatch.setattr(book.media, "_ffmpeg_lists", lambda: (None, None, {"aac"}, None))
        book._make_m4b(data, bid, b, st)
        return found

    return order


def test_a_book_begun_in_the_middle_plays_in_the_files_order(data, joined):
    bid = begin(data, [of(3), of(5)])
    run(data, bid)
    add(data, bid, [of(1), of(2), of(4), of(6)])
    run(data, bid)
    assert joined(data, bid) == [1, 2, 3, 4, 5, 6]
    assert sorted(names(data, bid)) == [f"{n:02d} - Part {n}.wav" for n in range(1, 7)]


@pytest.mark.parametrize("title", [("Intro", "Intro"), ("Intro", "INTRO"), ("Caf\u00e9", "Cafe\u0301")])
def test_a_chapter_added_to_an_old_book_leaves_the_other_files_alone(data, joined, title):
    bid = begin(data, [of(3, title[0], number=False), of(5, number=False)])
    run(data, bid)
    before = {name: (Path(book._load(data, bid)[0]["folder"]) / name).stat() for name in names(data, bid)}
    add(data, bid, [of(1, title[1]), of(2), of(4), of(6)])
    run(data, bid)
    after = names(data, bid)
    assert len({book._same_name(name) for name in after}) == 6, after
    folder = Path(book._load(data, bid)[0]["folder"])
    assert all((folder / name).stat().st_mtime_ns == was.st_mtime_ns for name, was in before.items())
    assert after[:2] == list(before), "no file is renamed"
    assert sorted(joined(data, bid)) == [1, 2, 3, 4, 5, 6]


def old_book(data):
    """Chapters 3 and 5 without places, then the others with them, as earlier versions made it."""
    bid = begin(data, [of(3, number=False), of(5, number=False)])
    run(data, bid)
    add(data, bid, [of(n, number=False) for n in PLACES[2:]])
    as_in_0_13_3(data, bid, [None, None, *PLACES[2:]])
    return bid


def as_in_0_13_3(data, bid, numbers):
    """The book's file as that version writes it."""
    b, _ = book._load(data, bid)
    b.pop("unread", None)
    for n, c in zip(numbers, b["chapters"]):
        del c["listed"]
        c["number"] = n
    book._write_book(data, bid, b)


PLACES = [3, 5, 1, 2, 4, 6]


@pytest.mark.parametrize("call", ["add", "resume", "reread"])
def test_the_app_can_tell_an_old_book_the_places_of_its_chapters(data, starts, joined, call):
    bid = old_book(data)
    book._RUNNING.clear()
    was = [c["file"] for c in book._load(data, bid)[0]["chapters"]]
    if call == "add":
        add(data, bid, [of(7)], numbers=PLACES)
    else:
        asked = {"id": bid, "numbers": PLACES} | ({"chapters": [0]} if call == "reread" else {})
        asyncio.run(getattr(book, f"book_{call}")(Ctx(data.root), asked))
        book._RUNNING.clear()
    run(data, bid)
    assert joined(data, bid)[:6] == [1, 2, 3, 4, 5, 6]
    assert [c["file"] for c in book._load(data, bid)[0]["chapters"]][:6] == was


def tell(data, bid, numbers, call="reread", read=()):
    """The app presses again-read (or Resume) with the places it knows; nothing is read."""
    asked = {"id": bid, "numbers": numbers} | ({"chapters": list(read)} if call == "reread" else {})
    asyncio.run(getattr(book, f"book_{call}")(Ctx(data.root), asked))
    book._RUNNING.clear()


def split_book(data):
    """Preface, ten parts of one long chapter and the Epilogue, all read."""
    bid = begin(data, [of(n) for n in range(1, 13)])
    run(data, bid)
    return bid


UNDONE = [1, *[None] * 10, 3]


@pytest.mark.parametrize("call", ["resume", "reread"])
def test_a_book_keeps_its_order_after_undo_split(data, starts, joined, call):
    bid = split_book(data)
    if call == "resume":
        add(data, bid, [of(13)])
    tell(data, bid, UNDONE, call, read=[11])
    run(data, bid)
    assert joined(data, bid)[:12] == list(range(1, 13))
    assert [c["number"] for c in book._load(data, bid)[0]["chapters"]][:12] == list(range(1, 13))


def test_a_resume_that_is_refused_stores_no_places(data, starts, monkeypatch):
    async def refuse(*_):
        raise EngineError("not_ready", "The models load.")

    bid = old_book(data)
    book._RUNNING.clear()
    before = (book.book_dir(data, bid) / "book.json").read_bytes()
    monkeypatch.setattr(book, "_check_search", refuse)
    with pytest.raises(EngineError):
        tell(data, bid, PLACES, "resume")
    assert (book.book_dir(data, bid) / "book.json").read_bytes() == before


def test_places_that_a_book_has_are_not_replaced(data):
    for numbers in ([4, 6], [5, 3], [None, 6]):
        bid = begin(data, [of(3), of(5)])
        tell(data, bid, numbers)
        assert [c["number"] for c in book._load(data, bid)[0]["chapters"]] == [3, 5], numbers


def test_places_that_do_not_fit_leave_an_old_books_order(data, joined):
    bid = old_book(data)
    for numbers in ([3, 5, 2, 3, 4, 6], [3, 5, 1, 2, 4, 7], [3, 3, 1, 2, 4, 6], [3, None, 1, 2, 4, 6], PLACES[:5]):
        tell(data, bid, numbers)
        assert [c.get("number") for c in book._load(data, bid)[0]["chapters"]] == [None, None, 1, 2, 4, 6], numbers
    run(data, bid)
    assert joined(data, bid) == [1, 3, 2, 5, 4, 6]


def test_chapters_gone_from_the_list_stay_after_the_one_they_followed(data, joined):
    bid = begin(data, [of(3), of(5)], total=7)
    add(data, bid, [of(1), of(2), of(4)], numbers=[3, 5], total=7)
    add(data, bid, [of(6) | {"number": 3}], numbers=[None, None, None, 1, 2], total=4)
    run(data, bid)
    assert joined(data, bid) == [1, 2, 3, 4, 5, 6]
    add(data, bid, [of(7) | {"number": 5}], numbers=[2, None, None, 1, 3, 4], total=5)
    run(data, bid)
    assert joined(data, bid) == [1, 2, 3, 4, 5, 6, 7]


def test_when_read_and_unread_chapters_left_the_list_the_order_is_that_of_0_13_3(data, joined):
    bid = begin(data, [of(5), of(6)], total=7)
    add(data, bid, [of(1), of(2)], numbers=[5, 6], total=7)
    add(data, bid, [of(7) | {"number": 2}], numbers=[None, None, None, 1], total=2)
    run(data, bid)
    assert joined(data, bid) == [1, 5, 2, 6, 7]
    add(data, bid, [of(8)], numbers=[5, 6, 1, 2, 7], total=8)
    run(data, bid)
    assert joined(data, bid) == [1, 2, 5, 6, 7, 8], "every place is known again"


def test_the_book_tells_the_places_of_its_chapters(data):
    def places(bid):
        rows = asyncio.run(book.book_get(Ctx(data.root), {"id": bid}))["chapter_list"]
        return [row["number"] for row in rows]

    assert places(begin(data, [of(3), of(5)])) == [3, 5]
    assert places(begin(data, [of(3, number=False), of(5, number=False)])) == [None, None]


OLD = {3: None, 5: None, 1: 1, 2: 2, 4: 4, 6: 6}
TWELVE = {n: n for n in range(1, 13)}
REST = {1: 1, 2: 2, 4: 4, 6: 6}
SORTED = [1, 2, 3, 4, 5, 6]
NONE: dict = {}

# What the user did: the book before (chapter: its place), the request, the chapters sent, `numbers`, the M4B after, the
# places stored after (with `after` where it is not 0), and how many chapters the list had before and has now.
CASES = {
    "starts with 3 and 5": (NONE, "start", {3: 3, 5: 5}, None, [3, 5], [3, 5]),
    "starts over the API without numbers": (NONE, "start", {3: None, 5: None}, None, [3, 5], [None, None]),
    "starts with two chapters of one text": (
        NONE,
        "start",
        {1: 1, "X": 2, "X'": 4, 5: 5},
        None,
        [1, "X", "X", 5],
        None,
    ),
    "reads the rest of a book of 3 and 5": ({3: 3, 5: 5}, "add", REST, [3, 5], SORTED, [3, 5, 1, 2, 4, 6]),
    "reads the rest over the API, with places": ({3: 3, 5: 5}, "add", REST, None, SORTED, None),
    "adds over the API without numbers": ({1: 1, 2: 2}, "add", {4: None, 3: None}, None, [1, 2, 4, 3], [1, 2, 3, 4]),
    "adds to an old book over the API without numbers": ({1: None, 2: None}, "add", {3: None}, None, [1, 2, 3], None),
    "adds to an old book over the API, with places": ({3: None, 5: None}, "add", REST, None, [1, 3, 2, 5, 4, 6], None),
    "reads the rest of an old book of 3 and 5": ({3: None, 5: None}, "add", REST, [3, 5], SORTED, [3, 5, 1, 2, 4, 6]),
    "adds to an old book with chapters added before": (OLD, "add", {7: 7}, [3, 5, 1, 2, 4, 6], [*SORTED, 7], None),
    "removes a placed chapter of an old book, adds": (
        OLD,
        "add",
        {7: 6},
        [3, 4, 1, 2, None, 5],
        [1, 3, 2, 5, 4, 6, 7],
        None,
        (7, 6),
    ),
    "removes a chapter without a place, adds": (
        OLD,
        "add",
        {7: 6},
        [3, None, 1, 2, 4, 5],
        [1, 3, 2, 5, 4, 6, 7],
        None,
        (7, 6),
    ),
    "removes a chapter without a place, adds an early one": (
        {3: None, 5: None, 40: 40},
        "add",
        {1: 1},
        [3, None, 39],
        [1, 3, 5, 40],
        [3, None, 39, 1],
        (40, 39),
    ),
    "resumes an old book": (OLD, "resume", NONE, [3, 5, 1, 2, 4, 6], SORTED, [3, 5, 1, 2, 4, 6]),
    "reads a chapter of an old book again": (OLD, "reread", NONE, [3, 5, 1, 2, 4, 6], SORTED, [3, 5, 1, 2, 4, 6]),
    "resumes an old book after a join": (OLD, "resume", NONE, [3, None, 1, 2, 4, 5], [1, 3, 2, 5, 4, 6], None),
    "resumes an old book of a shifted list": (OLD, "resume", NONE, [4, 6, 2, 3, 5, 7], [1, 3, 2, 5, 4, 6], None),
    "reads again a chapter of a book that the MCP server of 0.13.3 added 1 and 3 to": (
        {2: None, 4: None, 1: 3, 3: 4},
        "reread",
        NONE,
        [2, 4, 1, 3],
        [2, 4, 1, 3],
        [None, None, 3, 4],
    ),
    "is refused a resume of an old book": (OLD, "refused", NONE, [3, 5, 1, 2, 4, 6], [1, 3, 2, 5, 4, 6], None),
    "splits 3, reads 2": ({1: 1, 3: 3}, "add", {2: 2}, [1, 3], [1, 2, 3], [1, 3, 2]),
    "splits 3, reads its first half": ({1: 1, 3: 3}, "add", {"3a": 3}, [1, 3], [1, 3, "3a"], [1, 3, 3]),
    "splits 3, reads 4": ({1: 1, 3: 3}, "add", {4: 5}, [1, 3], [1, 3, 4], [1, 3, 5]),
    "splits 1 and 3, reads 2": ({1: 1, 3: 3}, "add", {2: 3}, [1, 4], [1, 2, 3], [1, 4, 3]),
    "splits 3 and 5, reads 4": ({1: 1, 3: 3, 5: 5}, "add", {4: 5}, [1, 3, 6], [1, 3, 4, 5], [1, 3, 6, 5]),
    "splits the first read chapter, reads the cover": ({3: 3, 4: 4}, "add", {1: 1}, [3, 5], [1, 3, 4], [3, 5, 1]),
    "joins 1 and 2, reads the joined one": ({1: 1, 3: 3}, "add", {12: 1}, [1, 2], [1, 12, 3], [1, 2, 1]),
    "joins two read chapters, reads the one before": ({2: 2, 3: 3}, "add", {1: 1}, [2, 2], [1, 2, 3], [[2, -1], 2, 1]),
    "removes 3, reads 2": ({1: 1, 3: 3}, "add", {2: 2}, [1, None], [1, 2, 3], [1, [2, 1], 2], (3, 2)),
    "removes 3, reads 4": ({1: 1, 3: 3}, "add", {4: 3}, [1, None], [1, 3, 4], [1, [2, 1], 3], (4, 3)),
    "removes 3, reads 2 after 4": ({1: 1, 3: [2, 1], 4: 3}, "add", {2: 2}, [1, None, 3], [1, 2, 3, 4], None, (3, 3)),
    "removes 3 and 5, reads 4": ({1: 1, 3: 3, 5: 5}, "add", {4: 3}, [1, None, None], [1, 3, 4, 5], None, (5, 3)),
    "removes the first read chapter, reads the cover": (
        {3: 3, 4: 4},
        "add",
        {1: 1},
        [None, 3],
        [1, 3, 4],
        [[2, 1], 3, 1],
        (4, 3),
    ),
    "removes the very first chapter, reads 3": (
        {1: 1, 2: 2},
        "add",
        {3: 2},
        [None, 1],
        [1, 2, 3],
        [[0, 1], 1, 2],
        (3, 2),
    ),
    "removes all that is read, reads 2": ({1: 1, 3: 3}, "add", {2: 1}, [None, None], [1, 2, 3], None, (3, 1)),
    "removes 1 and 2, all that is read, reads 3": ({1: 1, 2: 2}, "add", {3: 1}, [None, None], [1, 2, 3], None, (3, 1)),
    "removes unread ones at the start and the last read, reads on": (
        {7: 7, 8: 8},
        "add",
        {9: 3},
        [2, None],
        [7, 8, 9],
        [2, None, 3],
        (9, 3),
    ),
    "removes unread chapters, too, reads on": (
        {1: 1, 5: 5, 6: 6},
        "add",
        {7: 3},
        [1, None, 2],
        [1, 5, 6, 7],
        None,
        (7, 3),
    ),
    "undoes a split, reads a chapter again": (TWELVE, "reread", NONE, [1, *[None] * 10, 3], [*TWELVE], [*TWELVE]),
    "undoes a split, resumes": (TWELVE, "resume", NONE, [1, *[None] * 10, 3], [*TWELVE], [*TWELVE]),
    "undoes a split, reads the whole chapter": (
        TWELVE,
        "add",
        {20: 2},
        [1, *[2] * 10, 3],
        [*range(1, 12), 20, 12],
        None,
    ),
    "undoes a split of parts read out of order": (
        {1: 1, 4: 4, 5: 5, 2: 2, 6: 6},
        "add",
        {20: 2},
        [1, 2, 2, 2, 3],
        [1, 2, 4, 5, 20, 6],
        None,
    ),
    "undoes the split of the only chapter": ({1: 1, 2: 2, 3: 3}, "add", {20: 1}, [1, 1, 1], [1, 2, 3, 20], None),
    "reads between two chapters of one text": (
        {1: 1, "X": 2, "X'": 4, 5: 5},
        "add",
        {3: 3},
        [1, 2, 4, 5],
        [1, "X", 3, "X", 5],
        [1, 2, 4, 5, 3],
    ),
    "resumes an old book with two chapters of one text": (
        {1: None, "X": None, "X'": None, 5: None, 3: 3},
        "resume",
        NONE,
        [1, 2, 4, 5, 3],
        [1, "X", 3, "X", 5],
        None,
    ),
    "retitles a chapter, reads on": ({1: 1, 3: 3}, "add", {"2": 2, "3": 3}, [1, 3], [1, 2, 3], [1, 3, 2]),
    "reads 1 to 120 after 5 to 10": (
        {n: n for n in range(5, 11)},
        "add",
        {n: n for n in (*range(11, 121), *range(1, 5))},
        [*range(5, 11)],
        [*range(1, 121)],
        None,
    ),
    "removes Elm and the unread Dawn, reads Tide": (
        {"Elm": 2},
        "add",
        {"Tide": 1},
        [None],
        ["Elm", "Tide"],
        [None, 1],
        (3, 1),
    ),
    "removes Gate and the unread Ash, reads King": (
        {"Gate": 2},
        "add",
        {"King": 1},
        [None],
        ["Gate", "King"],
        [None, 1],
        (3, 1),
    ),
    "removes the unread Gate and Hill, reads Oak": (
        {"Hill": 2},
        "add",
        {"Oak": 1},
        [None],
        ["Hill", "Oak"],
        [None, 1],
        (5, 3),
    ),
    "removes Elm and the unread Dawn of an old book, reads Tide": (
        {"Elm": None},
        "add",
        {"Tide": 1},
        [None],
        ["Elm", "Tide"],
        [None, 1],
        (3, 1),
    ),
    "removes Gate and the unread Ash of an old book, reads King": (
        {"Gate": None},
        "add",
        {"King": 1},
        [None],
        ["Gate", "King"],
        [None, 1],
        (3, 1),
    ),
    "removes the unread Gate and Hill of an old book, reads Oak": (
        {"Hill": None},
        "add",
        {"Oak": 1},
        [None],
        ["Hill", "Oak"],
        [None, 1],
        (5, 3),
    ),
    "removes all that is read of an old book, reads on": (
        {"Elm": None},
        "add",
        {"Tide": 2},
        [None],
        ["Elm", "Tide"],
        [None, 2],
        (3, 2),
    ),
}


@pytest.mark.parametrize("case", CASES.values(), ids=CASES)
def test_the_m4b_has_the_order_of_the_list(data, starts, monkeypatch, joined, case):
    before, call, sent, numbers, order, places, (was, total) = case if len(case) == 7 else (*case, (99, 99))

    def rows(chapters):
        return [of(str(name).strip("'"), str(name)) | {"number": n} for name, n in chapters.items()]

    async def refuse(*_):
        raise EngineError("not_ready", "The models load.")

    bid = begin(data, rows(sent if call == "start" else before))
    if call != "start":
        if None in before.values():
            as_in_0_13_3(data, bid, before.values())
        else:
            b, _ = book._load(data, bid)
            for c, n in zip(b["chapters"], before.values()):
                c["number"], c["after"] = n if isinstance(n, list) else (n, 0)
            b["unread"] = was - sum(not c["after"] for c in b["chapters"])
            book._write_book(data, bid, b)
    if call == "add":
        add(data, bid, rows(sent), **({"numbers": numbers, "total": total} if numbers else {}))
    elif call == "refused":
        monkeypatch.setattr(book, "_check_search", refuse)
        with pytest.raises(EngineError):
            tell(data, bid, numbers, "resume")
    elif call != "start":
        tell(data, bid, numbers, call)
    b, st = book._load(data, bid)
    for i, cs in enumerate(st["chapters"]):
        path = data.tmp / f"{i}.wav"
        path.touch()
        cs.update(status="done", path=str(path), duration_s=1.0)
    book._save_state(data, bid, st)
    assert joined(data, bid) == order
    plays = [row["plays"] for row in book._chapter_rows(b, st)]
    assert [i for _, i in sorted(zip(plays, range(len(plays))))] == book._order(b["chapters"])
    if places:
        stored = [[c.get("number"), c["after"]] if c.get("after") else c.get("number") for c in b["chapters"]]
        assert stored == places


@pytest.mark.parametrize("numbers", ["3", [0], [True], ["3"], {"0": 3}])
def test_places_that_are_no_numbers_are_refused(data, numbers):
    bid = begin(data, [of(3)])
    with pytest.raises(EngineError) as refused:
        add(data, bid, [of(1)], numbers=numbers)
    assert refused.value.code == "bad_request"


@pytest.mark.parametrize("again", [[0], [1], [0, 1]])
def test_a_chapter_read_again_leaves_the_file_that_another_has_too(data, again):
    bid = begin(data, [of(1, "Intro", number=False), of(2, number=False)])
    run(data, bid)
    _, st = book._load(data, bid)
    shared = Path(st["chapters"][0]["path"])
    st["chapters"][1]["path"] = str(shared)
    book._save_state(data, bid, st)
    asyncio.run(book.book_reread(Ctx(data.root), {"id": bid, "chapters": again}))
    assert shared.is_file() == (again != [0, 1])
    run(data, bid)
    paths = [Path(cs["path"]) for cs in book._load(data, bid)[1]["chapters"]]
    assert all(path.is_file() for path in paths) and len({book._same_name(p.name) for p in paths}) == 2


def test_no_m4b_is_cut_short_by_a_chapter_whose_file_is_gone(data, joined):
    bid = begin(data, [of(1), of(2), of(3)])
    run(data, bid)
    Path(book._load(data, bid)[1]["chapters"][1]["path"]).unlink()
    with pytest.raises(EngineError) as refused:
        joined(data, bid)
    assert refused.value.code == "not_found" and "“Part 2”" in refused.value.message


@pytest.mark.parametrize(
    ("first", "then", "numbers"),
    [
        ([3, None], [], [3, 4]),
        ([None, 3], [], [4, 3]),
        ([None, None], [None, 5, None], [None, None, 6, 5, 7]),
        ([None, None], [None], [None, None, 3]),
        ([7], [None, 3], [7, 8, 3]),
    ],
)
def test_chapters_without_a_place_come_after_those_that_have_one(data, first, then, numbers):
    def chapters(places, at):
        return [of(at + i) | ({"number": n} if n else {"number": None}) for i, n in enumerate(places)]

    bid = begin(data, chapters(first, 20))
    if then:
        add(data, bid, chapters(then, 40))
    rows = book._load(data, bid)[0]["chapters"]
    assert [c.get("number") for c in rows] == numbers
    assert [int(c["file"][:2]) for c in rows] == [n or i + 1 for i, n in enumerate(numbers)]


def test_two_chapters_that_were_given_one_name_are_both_kept(data):
    bid = begin(data, [of(1, "Intro", number=False), of(2, number=False)])
    run(data, bid)
    add(data, bid, [of(3)])
    b, _ = book._load(data, bid)
    b["chapters"][2]["file"] = b["chapters"][0]["file"]
    book._write_book(data, bid, b)
    run(data, bid)
    assert names(data, bid) == ["01 - Intro.wav", "02 - Part 2.wav", "01 - Intro (2).wav"]
    for k in (2, 0):
        asyncio.run(book.book_reread(Ctx(data.root), {"id": bid, "chapters": [k]}))
        run(data, bid)
        assert names(data, bid) == ["01 - Intro.wav", "02 - Part 2.wav", "01 - Intro (2).wav"]


def test_file_names_sort_in_the_books_order_when_chapters_come_later(data, joined):
    bid = begin(data, [of(n) for n in range(5, 11)], total=120)
    add(data, bid, [of(n) for n in (*range(11, 121), *range(1, 5))])
    b, st = book._load(data, bid)
    assert sorted(c["file"] for c in b["chapters"]) == [f"{n:03d} - Part {n}" for n in range(1, 121)]
    for c, cs in zip(b["chapters"], st["chapters"]):
        path = data.tmp / f"{c['file']}.wav"
        path.touch()
        cs.update(status="done", path=str(path), duration_s=1.0)
    book._save_state(data, bid, st)
    assert joined(data, bid) == list(range(1, 121))


def test_an_old_book_keeps_the_width_of_its_numbers(data):
    bid = begin(data, [of(n) for n in range(1, 11)])
    add(data, bid, [of(n) for n in range(11, 121)])
    files = [c["file"] for c in book._load(data, bid)[0]["chapters"]]
    assert files == [f"{n:02d} - Part {n}" for n in range(1, 121)]


def test_chapters_without_numbers_are_counted_on(data, joined):
    bid = begin(data, [of(1, "Same", number=False), of(2, number=False)])
    add(data, bid, [of(3, "Same", number=False), of(4, number=False)])
    run(data, bid)
    assert names(data, bid) == ["01 - Same.wav", "02 - Part 2.wav", "03 - Same.wav", "04 - Part 4.wav"]
    assert joined(data, bid) == [1, 2, 3, 4]


def test_start_names_the_files_by_the_places_in_the_whole_file(data, starts):
    chapters = [of(3), of(5)]
    first = start(data, chapters=chapters, total=120)
    assert [c["file"] for c in book._load(data, first["id"])[0]["chapters"]] == ["003 - Part 3", "005 - Part 5"]
    absent = start(data, chapters=[of(3), of(book.MAX_CHAPTERS + 1)], total=None)
    assert [c["file"][:4] for c in book._load(data, absent["id"])[0]["chapters"]] == ["03 -", "04 -"]
    for total in (0, -1, "6", True, 1.5, book.MAX_CHAPTERS + 1):
        with pytest.raises(EngineError) as refused:
            start(data, chapters=chapters, total=total)
        assert refused.value.code == "bad_request", total
