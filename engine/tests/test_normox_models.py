import asyncio
import hashlib
import threading
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
from types import SimpleNamespace

import pytest
from mimvox_engine import normox
from mimvox_engine.registry import EngineError

NEW = {lang: f"new {lang} ".encode() * 20_000 for lang in ("en", "uk")}


class Hub:
    def __init__(self):
        self.asked, self.down, self.go = [], False, threading.Event()
        self.go.set()
        hub = self

        class Handler(BaseHTTPRequestHandler):
            def do_GET(self):
                lang = self.path.strip("/")
                hub.asked.append(lang)
                hub.go.wait(20)
                if hub.down:
                    self.send_error(503)
                    return
                self.send_response(200)
                self.send_header("Content-Length", str(len(NEW[lang])))
                self.end_headers()
                self.wfile.write(NEW[lang])

            def log_message(self, *_):
                pass

        self.server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
        threading.Thread(target=self.server.serve_forever, daemon=True).start()


@pytest.fixture
def hub(monkeypatch, tmp_path):
    hub = Hub()
    monkeypatch.setattr(normox, "URL", f"http://127.0.0.1:{hub.server.server_port}/{{}}")
    monkeypatch.setattr(normox, "MODELS", {c: (len(d), hashlib.sha256(d).hexdigest()) for c, d in NEW.items()})
    monkeypatch.setattr(normox, "_models", [tmp_path / "normox"])
    for name, empty in (("_readers", {}), ("_current", set()), ("_fetching", [None]), ("_jobs", [0])):
        monkeypatch.setattr(normox, name, empty)
    # What a model file holds stands in for what it says.
    monkeypatch.setattr(normox, "pieces", lambda _, lang: [normox.Piece(normox._model(lang).read_bytes()[:3].decode())])
    yield hub
    hub.go.set()
    hub.server.shutdown()
    hub.server.server_close()


@pytest.fixture
def ctx():
    events = []
    return SimpleNamespace(emit=lambda name, data: events.append((name, data)), events=events)


def older(langs=tuple(NEW)):
    normox._models[0].mkdir(exist_ok=True)
    for lang in langs:
        normox._model(lang).write_bytes(b"old model")


async def says(ctx, lang="uk"):
    return (await normox.text_normox(ctx, {"text": "5", "language": lang}))["pieces"][0]["text"]


async def until(true):
    for _ in range(500):
        if true():
            return
        await asyncio.sleep(0.01)
    raise AssertionError("it never came")


def test_the_first_use_downloads_every_model_and_then_reads(hub, ctx):
    assert asyncio.run(says(ctx)) == "new"
    assert hub.asked == ["uk", "en"], "the language that is waited for comes first"
    progress = [data for name, data in ctx.events if name == "normox.progress"]
    assert all(data["first"] for data in progress)
    assert [data["pct"] for data in progress] == sorted({data["pct"] for data in progress})
    assert (progress[0]["pct"], progress[-1]["pct"]) == (0, 100)
    assert ctx.events[-1] == ("normox.prepared", {"ok": True})
    assert sorted(p.name for p in normox._models[0].iterdir()) == ["normox-en.safetensors", "normox-uk.safetensors"]
    ctx.events.clear()
    assert asyncio.run(says(ctx)) == "new" and not ctx.events and len(hub.asked) == 2


def test_requests_at_the_same_time_share_one_download(hub, ctx):
    async def both():
        return await asyncio.gather(says(ctx), says(ctx, "en"), normox.normox_prepare(ctx, {"language": "uk"}))

    assert asyncio.run(both()) == ["new", "new", {}]
    assert sorted(hub.asked) == ["en", "uk"]


def test_newer_models_come_at_start_only_for_who_has_used_it(hub, ctx):
    asyncio.run(normox.update(ctx))
    assert not hub.asked and not ctx.events
    older(["en"])
    asyncio.run(normox.update(ctx))
    assert sorted(hub.asked) == ["en", "uk"]
    assert ("normox.progress", {"pct": 100, "first": False}) in ctx.events
    normox._current.clear()  # the next start
    asyncio.run(normox.update(ctx))
    assert len(hub.asked) == 2


def test_a_press_during_the_update_waits_for_it(hub, ctx):
    async def go():
        older()
        hub.go.clear()
        start = asyncio.create_task(normox.update(ctx))
        await until(lambda: hub.asked)
        press = asyncio.create_task(says(ctx))
        gone = asyncio.create_task(says(ctx))
        await asyncio.sleep(0.1)
        assert not press.done()
        gone.cancel()
        hub.go.set()
        assert await press == "new"
        await start

    asyncio.run(go())
    assert sorted(hub.asked) == ["en", "uk"]


def test_without_a_connection_the_first_use_says_so_and_the_next_one_tries_again(hub, ctx):
    hub.down = True
    with pytest.raises(EngineError) as failed:
        asyncio.run(says(ctx))
    assert (failed.value.code, failed.value.reason) == ("not_ready", "normox_models")
    assert ctx.events[-1] == ("normox.prepared", {"ok": False, "message": failed.value.message})
    assert not normox._models[0].exists()
    hub.down = False
    assert asyncio.run(says(ctx)) == "new"


def test_without_a_connection_older_models_still_read(hub, ctx):
    older()
    hub.down = True
    asyncio.run(normox.update(ctx))
    assert asyncio.run(says(ctx)) == "old"
    hub.down = False
    assert asyncio.run(says(ctx)) == "new"


def test_a_damaged_download_is_not_kept(hub, ctx, monkeypatch):
    monkeypatch.setitem(normox.MODELS, "uk", (len(NEW["uk"]), "0" * 64))
    with pytest.raises(EngineError):
        asyncio.run(says(ctx))
    assert not normox._models[0].exists()


def test_a_job_keeps_the_models_it_began_with(hub, ctx):
    older(["uk"])
    with normox.job():
        assert asyncio.run(says(ctx)) == "old"
        assert asyncio.run(says(ctx, "en")) == "new", "one that is missing still comes"
        assert hub.asked == ["en"]
        assert asyncio.run(says(ctx)) == "old"
    assert asyncio.run(says(ctx)) == "new"


def test_a_language_without_a_model_waits_for_nothing(hub, ctx):
    asyncio.run(normox.prepare(ctx, "zh"))
    assert not hub.asked
