import asyncio
import contextlib
import inspect
import io
import json
import os
import subprocess
import sys
import threading
import time
import types
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import aio, book, config, design, i18n, server, speech, tts, videoexport, watermark
from mimvox_engine import cast as casting
from mimvox_engine.backends import clone, holos, omnivoice
from mimvox_engine.dataset import media_ref
from mimvox_engine.redub import handlers as redub
from mimvox_engine.redub import tracks
from mimvox_engine.registry import EngineError
from mimvox_engine.training import handlers as training
from test_book import Backend, make, voice

TABLE = json.loads((Path(__file__).parents[2] / "crates/api/openapi/methods.json").read_text(encoding="utf-8"))
ON_THE_WAY = {"tts.chunk", "book.chapter", "voice.warm"}


class Engine(server.Server):
    def __init__(self, root):
        self.lines = io.BytesIO()
        super().__init__(self.lines, {}, root)
        self.at_work = asyncio.Event()

    async def block(self, *_args, **_kwargs):
        self.at_work.set()
        await asyncio.Event().wait()

    async def end(self):
        if self._jobs:
            await asyncio.wait(list(self._jobs.values()), timeout=10)
        return [(e["event"], e["data"]) for e in await self.said() if e.get("job") and ends(e["event"])]

    async def said(self):
        await self.flush()
        self._writer = aio.spawn(self._write_lines(), name="stdout-writer")
        said = [json.loads(line) for line in self.lines.getvalue().decode().splitlines()]
        json.dumps(said, ensure_ascii=False).encode()  # the app's parser refuses half of a surrogate pair, escaped too
        return said


def ends(event):
    return event not in ON_THE_WAY and not event.endswith("progress")


def codes(ended):
    return [(event, data.get("code")) for event, data in ended]


@pytest.fixture
def root(tmp_path):
    config.DataDir(tmp_path / "data").ensure()
    return tmp_path / "data"


@pytest.fixture(autouse=True)
def idle(monkeypatch):
    monkeypatch.setattr(tts, "_ACTIVE", [None])
    monkeypatch.setattr(tts, "_HOLDER", [None])
    monkeypatch.setattr(book, "_CASTING", [None])
    monkeypatch.setattr(training, "_active", None)
    for module, name in ((book, "_RUNNING"), (book, "_STOP"), (videoexport, "_running"), (watermark, "_running")):
        monkeypatch.setattr(module, name, type(getattr(module, name))())


async def nothing(*_args, **_kwargs):
    return None


def tts_generate(srv, monkeypatch):
    backend = Backend()
    backend.synthesize = srv.block
    segs = [types.SimpleNamespace(text="Hello.", speed=None, style=None, pause=0)]
    data = config.data_dir(srv)

    def body(job):
        return tts._generate(srv, job, data, backend, "en", "", segs, 0.8, "fast", "", "", 0.0, None, 1.0, "wav")

    return tts.start_exclusive(srv, body)


def book_start(srv, monkeypatch):
    backend = Backend()
    backend.synthesize = srv.block
    data = config.data_dir(srv)
    return book._start(srv, data, make(data), {"narrator": voice(backend)})


def book_cast(srv, monkeypatch):
    monkeypatch.setattr(book, "_search", srv.block)
    data = config.data_dir(srv)
    return tts.start_exclusive(srv, lambda j: book._cast_job(srv, j, data, [], [], {}, "key", False))


def redub_job(srv, monkeypatch):
    return redub._reg_job(srv, srv.block)


def redub_beside_others(srv, monkeypatch):
    return redub._reg_job(srv, srv.block, speech_job=True, exclusive=False)


async def redub_tracks(srv, monkeypatch):
    monkeypatch.setattr(tracks, "installed", lambda _data: True)
    monkeypatch.setattr(tracks, "_decode", lambda _path, folder: (folder / "mix.npy", 48_000))
    monkeypatch.setattr(speech, "get", lambda *_: types.SimpleNamespace(separate_tracks=srv.block))
    path = Path(srv.data_dir) / "a.wav"
    sf.write(path, np.zeros(48_000, np.float32), 48_000)
    return (await tracks.redub_tracks(srv, {"path": str(path)}))["job"]


def train_start(srv, monkeypatch):
    monkeypatch.setattr(training, "_train", srv.block)
    monkeypatch.setattr(training, "_active", "v")

    async def body(job):
        gpu = contextlib.AsyncExitStack()
        await training._job(srv, job, training._Run(), "v", Path(srv.data_dir), 1, 1.0, gpu, None)

    return srv.start_job(body)


def video_export(srv, monkeypatch):
    monkeypatch.setattr(videoexport, "make", srv.block)
    req = types.SimpleNamespace(dest=Path(srv.data_dir) / "a.mp4", fmt="mp4", position=None)
    job = srv.start_job(_async(lambda j: videoexport._run(srv, j, req)))
    videoexport._running.add(job)
    return job


async def watermark_read(srv, monkeypatch):
    def find(_sound, _seconds, tick):
        aio.call_soon(srv.at_work.set)
        for _ in range(10_000):
            tick("read", 0.5)
            time.sleep(0.001)

    monkeypatch.setattr(watermark.loudmark, "find", find)
    path = Path(srv.data_dir) / "a.wav"
    sf.write(path, np.zeros(48_000, np.float32), 48_000)
    return (await watermark.watermark_read(srv, {"path": str(path)}))["job"]


def reference_from_media(srv, monkeypatch):
    monkeypatch.setattr(media_ref, "_clean", srv.block)
    vdir = Path(srv.data_dir) / "voices" / "v"
    vdir.mkdir(parents=True)
    return srv.start_job(_async(lambda j: media_ref._job(srv, j, "v", vdir, [Path("a.wav")], None, False)))


def make_reference(srv, monkeypatch):
    monkeypatch.setattr(design, "_native_take", srv.block)
    data = config.data_dir(srv)
    return tts.start_exclusive(srv, lambda j: design._make_clip(srv, j, data, "v", "ru", None))


def _async(fn):
    async def body(job):
        await fn(job)

    return body


JOBS = {
    "tts.generate": (tts_generate, "tts.error"),
    "book.start": (book_start, "book.paused"),
    "book.resume": (book_start, "book.paused"),
    "book.cast": (book_cast, "book.cast_error"),
    "redub.transcribe": (redub_job, "redub.error"),
    "redub.dub": (redub_job, "redub.error"),
    "redub.render": (redub_beside_others, "redub.error"),
    "redub.tracks": (redub_tracks, "redub.error"),
    "redub.tracks_export": (redub_beside_others, "redub.error"),
    "train.start": (train_start, "train.error"),
    "train.resume": (train_start, "train.error"),
    "video.export": (video_export, "video.error"),
    "watermark.read": (watermark_read, "watermark.error"),
    "voices.reference_from_media": (reference_from_media, "voices.media.error"),
    "voices.make_reference": (make_reference, "voices.make_reference.error"),
}


def test_every_kind_of_job_is_tested_here():
    starts = {m["name"] for m in TABLE["methods"] if m.get("job")}
    assert starts - {"train.pause"} == set(JOBS)  # train.pause names a job that runs


@pytest.mark.parametrize("cancels", ["at once", "at work", "twice"])
@pytest.mark.parametrize("method", JOBS)
def test_a_cancelled_job_says_so_once(root, monkeypatch, method, cancels):
    start, event = JOBS[method]
    monkeypatch.setattr(speech, "yield_gpu", nothing)

    async def run():
        srv = Engine(root)
        job = start(srv, monkeypatch)
        if inspect.isawaitable(job):
            job = await job
        if cancels != "at once":
            await asyncio.wait_for(srv.at_work.wait(), 10)
        srv.cancel(job)  # what tts.cancel, redub.cancel, train.cancel and voices.media_cancel do with any job id
        if cancels == "twice":
            await asyncio.sleep(0)
            srv.cancel(job)
        return await srv.end()

    ended = asyncio.run(run())
    assert [e for e, _ in ended] == [event]
    assert event == "book.paused" or ended[0][1]["code"] == "cancelled"
    assert not tts.is_busy() and training._active is None
    assert not (book._RUNNING or book._STOP or videoexport._running or watermark._running)


@pytest.mark.parametrize("at_work", [False, True], ids=["at once", "at work"])
@pytest.mark.parametrize(
    ("ask", "event", "status"),
    [
        (None, "book.paused", "paused"),
        (book.book_pause, "book.paused", "paused"),
        (book.book_cancel, "book.error", "cancelled"),
    ],
    ids=["by job id", "pause", "cancel"],
)
def test_a_stopped_book_can_be_continued(root, monkeypatch, at_work, ask, event, status):
    data = config.DataDir(root)
    monkeypatch.setattr(book, "QUALITY_CHECKS", False)

    async def stop():
        srv = Engine(root)
        job = book_start(srv, monkeypatch)
        (bid,) = book._RUNNING
        if at_work:
            await srv.at_work.wait()
        await (ask(srv, {"id": bid}) if ask else tts.tts_cancel(srv, {"job": job}))
        return bid, await srv.end()

    async def go_on(bid):
        srv = Engine(root)
        book._start(srv, data, bid, {"narrator": voice()})
        return await srv.end()

    bid, ended = asyncio.run(stop())
    assert [e for e, _ in ended] == [event] and ended[0][1]["id"] == bid
    assert json.loads((book.book_dir(data, bid) / "state.json").read_text(encoding="utf-8"))["status"] == status
    assert [e for e, _ in asyncio.run(go_on(bid))] == ["book.done"]


def test_a_book_cancelled_while_it_pauses_is_cancelled(root, monkeypatch):
    data = config.DataDir(root)
    saving, go = threading.Event(), threading.Event()
    real = book._save_state

    def save(d, bid, state):
        if state["status"] == "paused":
            saving.set()
            go.wait(10)
        real(d, bid, state)

    monkeypatch.setattr(book, "_save_state", save)

    async def run():
        srv = Engine(root)
        book_start(srv, monkeypatch)
        (bid,) = book._RUNNING
        await srv.at_work.wait()
        await book.book_pause(srv, {"id": bid})
        await aio.run_io(saving.wait, 10)
        await book.book_cancel(srv, {"id": bid})
        go.set()
        return bid, await srv.end()

    bid, ended = asyncio.run(run())
    assert codes(ended) == [("book.error", "cancelled")]
    assert book._load(data, bid)[1]["status"] == "cancelled"


def test_a_book_the_closing_engine_stops_stays_recorded_as_running(root, monkeypatch):
    async def run():
        srv = Engine(root)
        job = book_start(srv, monkeypatch)
        (bid,) = book._RUNNING
        await srv.at_work.wait()
        srv._closing = True
        monkeypatch.setattr(aio, "_closing", [True])
        srv.cancel(job)
        return bid, await srv.end()

    bid, ended = asyncio.run(run())
    assert ended == []
    assert book._load(config.DataDir(root), bid)[1]["status"] == "running"


class Speech(omnivoice.OmniVoiceBackend):
    """Loaded; ``release`` ends once ``hold`` does, and ``load`` once ``slow`` does."""

    def __init__(self, hold=nothing):
        super().__init__()
        self._status, self.last_load = "ready", {"device": "cpu"}
        self.hold, self.loads, self.slow = hold, 0, nothing

    async def load(self, runtime):
        self.loads += 1
        await self.slow()
        self._status = "ready"

    async def release(self):
        self._status = "paused"
        await self.hold()


@pytest.fixture
def models(monkeypatch):
    def use(model):
        monkeypatch.setattr(tts, "OMNIVOICE", model)
        monkeypatch.setattr(tts.backends, "all_backends", lambda: [model])
        return model

    monkeypatch.setattr(tts, "_RVC_STATUS", ["missing"])
    monkeypatch.setattr(tts, "_SETTLED", None)
    monkeypatch.setattr(tts, "_prewarm_redub", lambda: None)
    for part in (tts.rvc, tts.speech, tts.zsvc):
        monkeypatch.setattr(part, "shutdown", nothing)
    return use


async def reloaded():
    for task in [t for t in aio._tasks if t.get_name() == "model-reload"]:
        await task


async def model_events(srv):
    return [e["data"]["tts"] for e in await srv.said() if e["event"] == "models"]


SPOKEN = "“Hi there,” she said."


def book_with_characters(srv):
    data = config.data_dir(srv)
    settings = {"voice_id": "v", "language": "en", "cast": "fast", "read_titles": False, "m4b": False}
    chapters = [{"title": "One", "text": SPOKEN, "words": 4}]
    bid = book._create(data, "Book", None, None, chapters, settings)["id"]
    return book._start(srv, data, bid, {"narrator": voice()})


def characters_alone(srv):
    data, bk = config.data_dir(srv), {"settings": {"language": "en", "cast": "fast"}}
    return tts.start_exclusive(srv, lambda j: book._cast_job(srv, j, data, [SPOKEN], [SPOKEN], bk, "key", False))


async def pause_book(srv, _job):
    await book.book_pause(srv, {"id": next(iter(book._RUNNING))})


async def cancel_book(srv, _job):
    await book.book_cancel(srv, {"id": next(iter(book._RUNNING))})


async def cancel_job(srv, job):
    srv.cancel(job)


@pytest.mark.parametrize(
    ("start", "stop", "event"),
    [
        (book_with_characters, pause_book, "book.paused"),
        (book_with_characters, cancel_book, "book.error"),
        (characters_alone, cancel_job, "book.cast_error"),
    ],
    ids=["book paused", "book cancelled", "search cancelled"],
)
def test_a_search_stopped_while_the_models_are_freed_loads_them_again(root, models, start, stop, event):
    async def run():
        srv = Engine(root)
        model = models(Speech(srv.block))
        job = start(srv)
        await asyncio.wait_for(srv.at_work.wait(), 10)
        assert tts.models_status()["tts"] == "paused"
        await stop(srv, job)
        ended = [e for e, _ in await srv.end() if e != "models"]
        await reloaded()
        return model, ended, await model_events(srv)

    model, ended, events = asyncio.run(run())
    assert ended == [event]
    assert model.loads == 1 and events == ["paused", "loading", "ready"]
    assert tts.models_status()["tts"] == "ready"


async def train_with(srv):
    async with tts.gpu_released(srv):
        return tts.models_status()["tts"]


async def search_with(srv):
    bk = {"settings": {"language": "en", "cast": "fast"}}
    return await book._analyze(srv, config.data_dir(srv), [SPOKEN], bk, lambda _pct: None, "mine")


@pytest.mark.parametrize("use", [train_with, search_with])
@pytest.mark.parametrize("how", ["cancelled", "failed"])
def test_a_release_that_does_not_finish_loads_the_models_again(root, models, monkeypatch, how, use):
    async def fail():
        raise RuntimeError("stuck")

    async def run():
        srv = Engine(root)
        model = models(Speech(srv.block if how == "cancelled" else nothing))
        if how == "failed":
            monkeypatch.setattr(tts.rvc, "shutdown", fail)
        task = asyncio.ensure_future(use(srv))
        if how == "cancelled":
            await asyncio.wait_for(srv.at_work.wait(), 10)
            task.cancel()
        with pytest.raises(asyncio.CancelledError if how == "cancelled" else RuntimeError):
            await task
        await reloaded()
        return model, await model_events(srv)

    model, events = asyncio.run(run())
    assert model.loads == 1 and events == ["paused", "loading", "ready"]
    assert tts.models_status()["tts"] == "ready"


@pytest.mark.parametrize("use", [train_with, search_with])
def test_the_closing_engine_loads_nothing_again(root, models, monkeypatch, use):
    async def run():
        srv = Engine(root)
        model = models(Speech(srv.block))
        task = asyncio.ensure_future(use(srv))
        await asyncio.wait_for(srv.at_work.wait(), 10)
        monkeypatch.setattr(aio, "_closing", [True])
        task.cancel()
        with pytest.raises(asyncio.CancelledError):
            await task
        await reloaded()
        return model, await model_events(srv)

    model, events = asyncio.run(run())
    assert model.loads == 0 and events == ["paused"]


@pytest.mark.parametrize("use", [train_with, search_with])
def test_a_busy_card_is_left_as_it_is(root, models, monkeypatch, use):
    monkeypatch.setattr(tts, "_ACTIVE", ["another"])

    async def run():
        srv = Engine(root)
        model = models(Speech())
        with pytest.raises(EngineError) as refused:
            await use(srv)
        await reloaded()
        return model, refused.value.code, await model_events(srv)

    model, code, events = asyncio.run(run())
    assert code == "busy" and model.loads == 0 and events == []
    assert tts.models_status() == {"tts": "ready", "rvc": "missing"}


def ask_for_the_cast(srv):
    return book.book_cast(srv, {"chapters": [{"title": "One", "text": SPOKEN}], "language": "en", "cast": "fast"})


@pytest.fixture
def searchable(monkeypatch):
    async def analyze(*_args):
        return {"language": "en", "mode": "fast", "characters": [], "chapters": [{"roles": {"0": "f"}}]}

    monkeypatch.setattr(casting, "installed", lambda _root: True)
    monkeypatch.setattr(casting, "analyze", analyze)
    monkeypatch.setattr(tts, "speech_language", lambda _params: ("en", None))


def test_no_speaker_search_starts_while_a_voice_trains(root, models, searchable):
    async def run():
        srv = Engine(root)
        model = models(Speech())
        async with tts.gpu_released(srv):
            with pytest.raises(EngineError) as refused:
                await ask_for_the_cast(srv)
            await srv.end()
            during = model.loads, tts.models_status(), tts.is_busy(), await model_events(srv)
        await reloaded()
        return refused.value, during

    refused, during = asyncio.run(run())
    assert (refused.code, refused.reason, refused.message) == ("not_ready", "paused", i18n.t("tts.paused"))
    assert during == (0, {"tts": "paused", "rvc": "paused"}, False, ["paused"])


def test_no_speaker_search_starts_while_the_models_load(root, models, searchable):
    async def run():
        srv = Engine(root)
        model = models(Speech())
        tts._set_status(None, tts="loading", rvc="loading")
        with pytest.raises(EngineError) as refused:
            await ask_for_the_cast(srv)
        await srv.end()
        return refused.value, model.loads, tts.models_status()["tts"]

    refused, loads, status = asyncio.run(run())
    assert (refused.code, refused.reason) == ("not_ready", "loading")
    assert loads == 0 and status == "loading"


def test_a_second_speaker_search_is_told_about_the_first(root, models, searchable, monkeypatch):
    async def run():
        srv = Engine(root)
        models(Speech())
        monkeypatch.setattr(casting, "analyze", srv.block)
        job = (await ask_for_the_cast(srv))["job"]
        await asyncio.wait_for(srv.at_work.wait(), 10)
        with pytest.raises(EngineError) as refused:
            await ask_for_the_cast(srv)
        srv.cancel(job)
        await srv.end()
        return refused.value

    refused = asyncio.run(run())
    assert (refused.code, refused.reason) == ("busy", "cast")


def test_a_speaker_search_with_the_models_ready_runs_and_is_kept(root, models, searchable):
    async def run():
        srv = Engine(root)
        model = models(Speech())
        assert (await ask_for_the_cast(srv))["job"]
        ended = [e for e, _ in await srv.end() if e != "models"]
        tts._set_status(None, tts="paused", rvc="paused")
        kept = await ask_for_the_cast(srv)
        return model.loads, ended, await model_events(srv), kept["job"]

    loads, ended, events, again = asyncio.run(run())
    assert ended == ["book.cast_done"] and again is None
    assert loads == 1 and events == ["paused", "loading", "ready"]


@pytest.fixture
def trainable(root, monkeypatch):
    monkeypatch.setattr(training, "_check_runtime", lambda _ctx: None)
    monkeypatch.setattr(training, "_dataset_seconds", lambda _folder: (1, 600.0))

    def ask(srv):
        return training._launch(srv, "v", root / "voices" / "v", None, None, discard_first=False)

    return ask


def test_no_training_starts_while_the_speech_model_warms_up(root, models, trainable):
    async def run():
        srv = Engine(root)
        models(Speech())
        tts._set_status(None, tts="ready", rvc="loading")
        with pytest.raises(EngineError) as refused:
            await trainable(srv)
        return refused.value, tts.models_status(), training._active

    refused, status, active = asyncio.run(run())
    assert (refused.code, refused.reason) == ("not_ready", "loading")
    assert refused.message == i18n.t("training.models_loading")
    assert status == {"tts": "ready", "rvc": "loading"} and active is None


def test_a_second_training_is_told_about_the_first(root, models, trainable, monkeypatch):
    monkeypatch.setattr(training, "_active", "other")

    async def run():
        models(Speech())
        tts._set_status(None, tts="missing", rvc="paused")
        with pytest.raises(EngineError) as refused:
            await trainable(Engine(root))
        return refused.value

    refused = asyncio.run(run())
    assert (refused.code, refused.message) == ("busy", i18n.t("training.already_running"))


async def start_book(srv, settings):
    asked = {"title": "Book", "voice_id": "v", "language": "en", "chapters": [{"title": "One", "text": SPOKEN}]}
    return await book.book_start(srv, {**asked, **settings})


async def resume_book(srv, settings):
    chapters = [{"title": "One", "text": SPOKEN, "words": 4}]
    st = book._settings({"voice_id": "v", "language": "en", **settings})
    bid = book._create(config.data_dir(srv), "Book", None, None, chapters, st)["id"]
    return await book.book_resume(srv, {"id": bid})


@pytest.mark.parametrize("ask", [start_book, resume_book])
@pytest.mark.parametrize(
    ("characters", "searched", "state", "refused"),
    [
        (True, False, "loading", ("not_ready", "loading")),
        (True, True, "loading", None),
        (False, False, "loading", None),
        (True, False, "ready", None),
    ],
)
def test_a_book_waits_for_the_models_only_to_find_its_speakers(
    root, models, searchable, monkeypatch, ask, characters, searched, state, refused
):
    """Read by a model that is ready while OmniVoice still loads."""

    async def ready_voice(*_args):
        return voice()

    async def run():
        srv = Engine(root)
        models(Speech())
        monkeypatch.setattr(book, "_voice", ready_voice)
        monkeypatch.setattr(book, "_run", nothing)
        data = config.data_dir(srv)
        if searched:
            found = {"language": "en", "mode": "fast", "characters": [], "chapters": [{"roles": {"0": "f"}}]}
            book._save_cast(data, casting.key([SPOKEN], "en", "fast"), found, [SPOKEN])
        tts._set_status(None, tts=state, rvc=state)
        try:
            assert (await ask(srv, {"voices": {"men": "m"}} if characters else {}))["job"]
            answer = None
        except EngineError as exc:
            answer = exc.code, exc.reason
        await srv.end()
        return answer, len(list(book.books_dir(data).iterdir())) if book.books_dir(data).exists() else 0

    answer, projects = asyncio.run(run())
    assert answer == refused
    assert projects == (0 if refused and ask is start_book else 1)


async def ask_for_a_text(srv):
    return await tts.tts_generate(srv, {"text": "Hello.", "voice_id": "v", "accent": "own"})


async def book_to_search(srv):
    return book_with_characters(srv)


async def search_alone(srv):
    return (await ask_for_the_cast(srv))["job"]


async def cancel_search(srv, _job):
    await book.book_cast_cancel(srv, {})


STOPS = pytest.mark.parametrize(
    ("start", "stop", "event"),
    [
        (book_to_search, pause_book, "book.paused"),
        (book_to_search, cancel_book, "book.error"),
        (search_alone, cancel_search, "book.cast_error"),
    ],
    ids=["book.pause", "book.cancel", "book.cast_cancel"],
)


@pytest.fixture
def reloading(root, models, searchable, trainable, monkeypatch):
    """An engine whose speech model loads until ``go`` is set."""

    async def trained(ctx, job, *_args):
        ctx.emit("train.done", {}, job=job)

    async def spoken(ctx, job, *_args):
        ctx.emit("tts.done", {}, job=job)

    monkeypatch.setattr(training, "_train", trained)
    monkeypatch.setattr(tts, "_generate", spoken)
    folder = root / "voices" / "v"
    folder.mkdir(parents=True)
    (folder / "voice.json").write_text('{"id": "v", "name": "V", "language": "en"}', encoding="utf-8")
    sf.write(folder / "reference.wav", np.zeros(48_000, np.float32), 24_000)

    def make_engine():
        srv, model = Engine(root), models(Speech())
        srv.loading, srv.go = asyncio.Event(), asyncio.Event()

        async def slow():
            srv.loading.set()
            await srv.go.wait()

        model.slow = slow
        monkeypatch.setattr(model, "count_tokens", len)
        monkeypatch.setattr(tts, "speech_language", lambda _params: ("en", model))
        return srv, model

    return make_engine


async def refusals(srv, trainable):
    said = []
    for ask in (ask_for_a_text, trainable, ask_for_the_cast, lambda e: start_book(e, {"voices": {"men": "v"}})):
        with pytest.raises(EngineError) as refused:
            await ask(srv)
        said.append((refused.value.code, refused.value.reason))
    return said


async def takes_work(srv, trainable):
    """A text, then a training, each to its end."""
    for ask in (ask_for_a_text, trainable):
        assert (await ask(srv))["job"]
        await srv.end()
        await reloaded()


def fails(*_args):
    raise RuntimeError("no answer")


@STOPS
def test_a_job_stopped_while_the_models_load_after_its_search_leaves_them_loading(
    root, reloading, trainable, start, stop, event
):
    async def run():
        srv, model = reloading()
        job = await start(srv)
        await asyncio.wait_for(srv.loading.wait(), 10)
        await stop(srv, job)
        ended = [e for e, _ in await srv.end() if e != "models"]
        during = await model_events(srv), await refusals(srv, trainable), model.loads
        srv.go.set()
        await reloaded()
        order = [e["data"]["tts"] if e["event"] == "models" else e["event"] for e in await srv.said()]
        after = [e for e in order if not e.endswith("progress")], tts.models_status()["tts"], model.loads
        await takes_work(srv, trainable)
        return ended, during, after

    ended, (before, refused, loads), after = asyncio.run(run())
    assert ended == [event]
    assert before == ["paused", "loading"] and loads == 1
    assert refused == [("not_ready", "loading")] * 4
    assert after == (["paused", "loading", event, "ready"], "ready", 1)


@STOPS
@pytest.mark.parametrize("how", ["failed", "cancelled"])
def test_a_stop_while_the_models_load_after_a_broken_search_leaves_them_loading(
    root, reloading, trainable, monkeypatch, how, start, stop, event
):
    async def run():
        srv, model = reloading()
        monkeypatch.setattr(casting, "analyze", fails if how == "failed" else srv.block)
        job = await start(srv)
        if how == "cancelled":
            await asyncio.wait_for(srv.at_work.wait(), 10)
            await stop(srv, job)
        await asyncio.wait_for(srv.loading.wait(), 10)
        if job in srv._jobs:
            await asyncio.wait([srv._jobs[job]], timeout=5)
        if job in srv._jobs:
            await stop(srv, job)
        ended = [e for e, _ in await srv.end() if e != "models"]
        loading = await model_events(srv)
        srv.go.set()
        await reloaded()
        await takes_work(srv, trainable)
        return ended, loading, model.loads

    ended, loading, loads = asyncio.run(run())
    assert ended == [event if how == "cancelled" else event.replace("paused", "error")]
    assert loading == ["paused", "loading"]
    assert loads == 2  # the search's, and the one after the training


def test_a_load_that_fails_after_a_stopped_job_is_reported(root, reloading, monkeypatch):
    async def run():
        srv, model = reloading()
        slow = model.slow

        async def broken():
            await slow()
            raise RuntimeError("no such file")

        model.slow = broken
        await search_alone(srv)
        await asyncio.wait_for(srv.loading.wait(), 10)
        await cancel_search(srv, None)
        await srv.end()
        srv.go.set()
        await reloaded()
        return await model_events(srv)

    assert asyncio.run(run()) == ["paused", "loading", "missing"]


@pytest.mark.parametrize("start", [book_to_search, search_alone])
def test_an_engine_that_closes_while_the_models_load_after_a_search_ends_its_job(root, reloading, monkeypatch, start):
    async def run():
        srv, model = reloading()
        job = await start(srv)
        await asyncio.wait_for(srv.loading.wait(), 10)
        monkeypatch.setattr(aio, "_closing", [True])
        task = srv._jobs[job]
        task.cancel()
        await asyncio.wait([task], timeout=10)
        srv.go.set()
        await reloaded()
        return task.done(), model.loads, await model_events(srv)

    assert asyncio.run(run()) == (True, 1, ["paused", "loading"])


@pytest.mark.parametrize("ask", [start_book, resume_book])
def test_a_training_taken_while_a_book_is_checked_refuses_the_book(root, reloading, trainable, monkeypatch, ask):
    """The voice was checked before the training took the card, the generation slot after."""
    checked = book._voices

    async def run():
        srv, _model = reloading()

        async def then_a_training(*args):
            found = await checked(*args)
            assert (await trainable(srv))["job"]
            return found

        monkeypatch.setattr(book, "_voices", then_a_training)
        monkeypatch.setattr(training, "_train", srv.block)
        srv.go.set()
        try:
            with pytest.raises(EngineError) as refused:
                await ask(srv, {"voices": {"men": "v"}})
        finally:
            for job in list(srv._jobs):
                srv.cancel(job)
            await srv.end()
            await reloaded()
        return refused.value, len(list(book.books_dir(config.data_dir(srv)).iterdir()))

    refused, projects = asyncio.run(run())
    assert (refused.code, refused.reason) == ("not_ready", "paused")
    assert projects == (0 if ask is start_book else 1)


class Second:
    """A model that loads on its first use, beside OmniVoice."""

    def __init__(self):
        super().__init__()
        self._status, self.loads = "idle", 0

    async def _ensure_loaded(self):
        self.loads += 1
        self._status = "ready"


class Clone(Second, clone.WorkerBackend):
    def __init__(self):
        clone.WorkerBackend.__init__(self, "zonos", "ZONOS3-Mini", frozenset({"en"}), (), False)
        self._status, self.loads = "idle", 0

    def installed(self, runtime, honour_off=True):
        return True


class Holos(Second, holos.HolosBackend):
    languages = frozenset({"en"})


@pytest.fixture(params=[Clone, Holos])
def beside(request, reloading, monkeypatch):
    """An engine with a second speech model, which reads; OmniVoice leaves the card once ``left`` is set."""
    monkeypatch.setattr(holos, "installed", lambda _runtime: True)

    def make_engine():
        srv, omni = reloading()
        second = request.param()
        srv.leaving, srv.left = asyncio.Event(), asyncio.Event()

        async def leave():
            srv.leaving.set()
            await srv.left.wait()

        omni.hold = leave
        srv.go.set()
        monkeypatch.setattr(tts.backends, "all_backends", lambda: [omni, second])
        monkeypatch.setattr(tts, "speech_language", lambda _params: ("en", second))
        return srv, omni, second

    return make_engine


def book_in_one_voice(srv):
    return start_book(srv, {})


def book_with_a_man(srv):
    return start_book(srv, {"voices": {"men": "v"}})


@pytest.mark.parametrize("ask", [book_with_a_man, ask_for_a_text], ids=["book", "text"])
@pytest.mark.parametrize("sent", ["with the training", "once paused"])
def test_a_training_keeps_every_speech_model_away(root, beside, trainable, monkeypatch, sent, ask):
    async def run():
        srv, _omni, second = beside()
        allowed = book.voices.check_commercial
        train = []

        async def training_starts():
            if not train:
                train.append(asyncio.ensure_future(trainable(srv)))
                await asyncio.wait_for(srv.leaving.wait(), 10)

        async def then_the_training(*args):  # after the check of the model, before the generation slot is taken
            await allowed(*args)
            await training_starts()

        if sent == "once paused":
            await training_starts()
        else:
            monkeypatch.setattr(book.voices, "check_commercial", then_the_training)
        try:
            with pytest.raises(EngineError) as refused:
                await ask(srv)
            during = second.status(), tts.is_busy(), await model_events(srv)
        finally:
            srv.left.set()
            await train[0]
            await srv.end()
            await reloaded()
        after = second.status(), tts.models_status()["tts"]
        assert (await ask(srv))["job"]
        await srv.end()
        return refused.value, during, after

    refused, during, after = asyncio.run(run())
    assert (refused.code, refused.reason) == ("not_ready", "paused")
    assert during == ("paused", False, ["paused"])
    assert after == ("idle", "ready")


@pytest.mark.parametrize("before", ["idle", "ready", "missing"])
@pytest.mark.parametrize("how", ["finished", "cancelled", "closing"])
@pytest.mark.parametrize("use", [train_with, search_with])
def test_every_speech_model_is_taken_away_and_given_back(root, beside, monkeypatch, use, how, before):
    async def run():
        srv, omni, second = beside()
        second._status = before
        if before == "missing":
            monkeypatch.setattr(second, "installed", lambda *_args: False, raising=False)
            monkeypatch.setattr(holos, "installed", lambda _runtime: False)
        task = asyncio.ensure_future(use(srv))
        await asyncio.wait_for(srv.leaving.wait(), 10)
        during = second.status()
        if how == "closing":
            monkeypatch.setattr(aio, "_closing", [True])
        if how == "finished":
            srv.left.set()
        else:
            task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await task
        await reloaded()
        return during, second.status(), second.loads, omni.status()

    monkeypatch.setattr(tts, "_ACTIVE", ["mine" if use is search_with else None])
    during, after, loads, omni = asyncio.run(run())
    away = "missing" if before == "missing" else "paused"
    assert during == away and loads == 0
    if how == "closing":
        assert (after, omni) == (away, "paused")
    else:
        assert (after, omni) == ("missing" if before == "missing" else "idle", "ready")


@pytest.mark.parametrize("ask", [book_in_one_voice, ask_for_a_text], ids=["book", "text"])
def test_a_model_that_starts_to_load_during_the_checks_is_waited_for(root, beside, monkeypatch, ask):
    async def run():
        srv, _omni, second = beside()
        allowed = book.voices.check_commercial

        async def then_a_load(*args):
            await allowed(*args)
            second._status = "loading"

        monkeypatch.setattr(book.voices, "check_commercial", then_a_load)
        monkeypatch.setattr(book, "_run", nothing)
        job = (await ask(srv))["job"]
        await srv.end()
        return job

    assert asyncio.run(run())


class RealHolos(holos.HolosBackend):
    """Its worker answers a load once ``go`` is set."""

    def __init__(self):
        super().__init__()
        self._status = "idle"
        self.asked, self.go, self.fails = asyncio.Event(), asyncio.Event(), False

    async def _call(self, _op, _params, timeout=None):
        self.asked.set()
        await self.go.wait()
        if self.fails:
            raise EngineError("internal", "It stopped.")
        return {}


class RealClone(clone.WorkerBackend):
    _call = RealHolos._call

    def __init__(self):
        super().__init__("zonos", "ZONOS3-Mini", frozenset({"en"}), (), False)
        self._status = "idle"
        self.asked, self.go, self.fails = asyncio.Event(), asyncio.Event(), False


@pytest.mark.parametrize("make_model", [RealHolos, RealClone])
@pytest.mark.parametrize("paused", [False, True])
@pytest.mark.parametrize("how", ["finished", "failed", "cancelled"])
def test_a_load_that_ends_leaves_the_state_true(monkeypatch, make_model, paused, how):
    monkeypatch.setattr(holos, "installed", lambda _runtime: True)

    async def run():
        model = make_model()
        load = asyncio.ensure_future(model.prepare())
        await asyncio.wait_for(model.asked.wait(), 10)
        if paused:
            model.pause()
        model.fails = how == "failed"
        if how == "cancelled":
            load.cancel()
        model.go.set()
        await asyncio.wait({load})
        return model.status()

    assert asyncio.run(run()) == ("paused" if paused else "ready" if how == "finished" else "idle")


def test_word_stress_says_that_a_voice_trains(monkeypatch):
    model = holos.HolosBackend()
    model._status = "paused"
    monkeypatch.setattr(tts, "HOLOS", model)
    with pytest.raises(EngineError) as refused:
        asyncio.run(tts.text_stress(None, {"text": "Замок"}))
    assert (refused.value.code, refused.value.reason) == ("not_ready", "paused")


@pytest.mark.parametrize("beside", [Clone], indirect=True)
def test_the_speech_state_is_paused_without_omnivoice_too(root, beside):
    async def run():
        srv, omni, _second = beside()
        omni._absent, omni._status = True, "missing"
        omni.load = omni.release = nothing
        assert tts.models_status()["tts"] == "ready"
        async with tts.gpu_released(srv):
            during = tts.models_status()["tts"]
        await reloaded()
        return during, tts.models_status()["tts"], await model_events(srv)

    during, after, events = asyncio.run(run())
    assert (during, after) == ("paused", "ready")
    assert events[0] == "paused" and events[-1] == "ready"


@pytest.mark.parametrize("use", [train_with, search_with])
def test_the_models_are_away_during_the_work_and_loaded_after(root, models, monkeypatch, use):
    async def analyze(*_args):
        return tts.models_status()["tts"]

    monkeypatch.setattr(casting, "analyze", analyze)
    monkeypatch.setattr(tts, "_ACTIVE", ["mine" if use is search_with else None])

    async def run():
        srv = Engine(root)
        model = models(Speech())
        during = await use(srv)
        await reloaded()
        return model, during, await model_events(srv)

    model, during, events = asyncio.run(run())
    assert during == "paused" and model.loads == 1 and events == ["paused", "loading", "ready"]


def test_media_cancelled_while_the_voice_warms_is_done(root, monkeypatch):
    """The reference is in place by then."""
    monkeypatch.setattr(media_ref, "_install", lambda *_args: {"start_s": 0.0})
    monkeypatch.setattr(media_ref, "_write_pool", lambda *_args: None)

    async def clean(*_args):
        flags = {"truncated": False, "music_removed": False}
        return {"y": np.zeros(10), "rate": 0, "windows": [], "clip_pen": 0, **flags}

    async def run():
        srv = Engine(root)
        job = reference_from_media(srv, monkeypatch)
        monkeypatch.setattr(media_ref, "_clean", clean)
        monkeypatch.setattr(tts, "voices_warm", srv.block)
        await asyncio.wait_for(srv.at_work.wait(), 10)
        srv.cancel(job)
        return await srv.end()

    ((event, data),) = asyncio.run(run())
    assert event == "voices.media.done" and data["applied"] is True and data["warming"] is False


def told(root, body, cancel_after=None, closing=False):
    """The end events of one job, cancelled after so many turns of the loop."""

    async def run():
        srv = Engine(root)
        srv._closing = closing
        job = srv.start_job(body(srv))
        if cancel_after is not None:
            for _ in range(cancel_after):
                await asyncio.sleep(0)
            srv.cancel(job)
        return await srv.end()

    return codes(asyncio.run(run()))


def test_the_engine_speaks_for_a_job_that_says_nothing(root):
    def waits(_srv):
        return _async(lambda _job: asyncio.Event().wait())

    def returns(_srv):
        return _async(nothing)

    def fails(_srv):
        return _async(lambda _job: aio.run_io(int, "x"))

    for after in range(3):
        assert told(root, waits, after) == [("job.error", "cancelled")]
    assert told(root, waits, 2, closing=True) == []
    assert told(root, returns) == [("job.error", "internal")]
    assert told(root, returns, closing=True) == []
    assert told(root, fails) == [("job.error", "internal")]


def test_a_cancelled_job_of_any_kind_is_told_in_neutral_words(root):
    async def run():
        srv = Engine(root)
        job = srv.start_job(_async(lambda _job: asyncio.Event().wait()))
        await asyncio.sleep(0)
        srv.cancel(job)
        return await srv.end()

    assert asyncio.run(run()) == [("job.error", {"code": "cancelled", "message": i18n.t("errors.task_cancelled")})]
    for code in i18n.LANGUAGES:
        said = i18n._table(code)
        assert said["errors.task_cancelled"] not in ("", said["tts.cancelled"]), code


STARTS = """
from mimvox_engine import server
from mimvox_engine.registry import EngineError
server._data_folder = lambda text: EngineError("not_ready", "No folder caf\\udce9.", reason="path.missing")
server.memguard.enter_scope = server.memguard.setup = lambda: None
server.main(["serve", "--runtime", "r.toml", "--data-dir", "d"])
"""


def test_a_start_that_fails_is_told_whatever_the_folder_is_called():
    env = {**os.environ, "PYTHONPATH": str(Path(server.__file__).parents[1])}
    command = [sys.executable, "-c", STARTS]
    done = subprocess.run(command, check=False, capture_output=True, stdin=subprocess.DEVNULL, env=env)
    failed = {"reason": "path.missing", "message": "No folder caf?."}
    assert done.returncode == 1
    assert json.loads(done.stdout) == {"event": "failed", "job": None, "data": failed}, done.stderr.decode()


def test_a_job_that_said_it_ended_is_left_to_tidy_up(root):
    tidied = []

    def tidies(srv):
        async def body(job):
            srv.emit("x.done", {}, job=job)
            await asyncio.sleep(0.01)
            tidied.append(job)
            raise EngineError("internal", "late")

        return body

    assert told(root, tidies, 3) == [("x.done", None)] and tidied == ["job-1"]


def test_only_the_first_end_is_sent(root):
    def twice(srv):
        async def body(job):
            await aio.run_io(srv.emit, "train.paused", {}, job)
            srv.emit("train.error", {"code": "cancelled"}, job=job)

        return body

    assert told(root, twice) == [("train.paused", None)]


def raises(exc):
    def start(_srv):
        async def body(_job):
            raise exc

        return body

    return start


@pytest.mark.parametrize(
    "exc",
    [
        FileNotFoundError("/tmp/\udce9"),
        ValueError("bad \udce9 name"),
        EngineError("internal", "bad \udce9 name"),
        EngineError("internal", "Stopped.", {1}),
    ],
    ids=["a file name", "a value", "a sentence", "no text"],
)
def test_a_failure_is_told_whatever_its_text(root, exc):
    assert told(root, raises(exc)) == [("job.error", "internal")]


def test_an_end_event_keeps_what_utf_8_can_hold(root):
    async def run():
        srv = Engine(root)

        async def body(job):
            srv.emit("x.done", {"path": "/tmp/caf\udce9 café"}, job=job)

        srv.start_job(body)
        return await srv.end()

    assert asyncio.run(run()) == [("x.done", {"path": "/tmp/caf? café"})]


def test_a_job_whose_last_event_cannot_be_written_still_ends(root):
    def reports(srv):
        async def body(job):
            try:
                srv.emit("x.done", {"value": {1}}, job=job)
            except TypeError:
                srv.emit("x.error", {"code": "internal"}, job=job)

        return body

    def gives_up(srv):
        async def body(job):
            srv.emit("x.done", {"value": {1}}, job=job)

        return body

    assert told(root, reports) == [("x.error", "internal")]
    assert told(root, gives_up) == [("job.error", "internal")]


@pytest.mark.parametrize("value", ["\udce9", {1}], ids=["a lone surrogate", "a set"])
def test_a_second_end_is_dropped_whatever_it_holds(root, value):
    went_on = []

    def twice(srv):
        async def body(job):
            srv.emit("x.done", {}, job=job)
            srv.emit("x.error", {"value": value}, job=job)
            went_on.append(job)

        return body

    assert told(root, twice) == [("x.done", None)] and went_on == ["job-1"]


def test_a_request_is_answered_whatever_the_text(root, monkeypatch):
    def refuses(_ctx, _params):
        raise EngineError("not_found", "no \udce9", "\udce9")

    def fails(_ctx, _params):
        raise ValueError("\udce9")

    def odd(_ctx, _params):
        raise EngineError("not_found", "Gone.", {1})

    methods = {
        "refuses": refuses,
        "odd": odd,
        "fails": fails,
        "text": lambda _ctx, _params: {"name": "caf\udce9"},
        "no text": lambda _ctx, _params: {"name": {1}},
    }
    monkeypatch.setattr(server, "handlers", lambda: methods)

    async def run():
        srv = Engine(root)
        for name in methods:
            srv.on_line(json.dumps({"id": name, "method": name}).encode())
        await asyncio.wait_for(asyncio.gather(*srv._requests, return_exceptions=True), 10)
        return {m["id"]: m for m in await srv.said()}

    got = asyncio.run(run())
    assert got["text"]["result"] == {"name": "caf?"}
    codes = {name: got[name]["error"]["code"] for name in ("refuses", "odd", "fails", "no text") if name in got}
    assert codes == {"refuses": "not_found", "odd": "internal", "fails": "bad_request", "no text": "internal"}


def test_the_engine_knows_the_events_that_end_a_job():
    for event in TABLE["events"]:
        if event.get("job"):
            assert server.ends_job(event["name"]) == ends(event["name"]), event["name"]
