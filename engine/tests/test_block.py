import asyncio
import io
import json

import pytest
import soundfile as sf
from mimvox_engine import aio, backends, block, config, licence, normox, reflang, server, tts
from mimvox_engine.backends import clone
from test_book import Backend


class Voice(Backend):
    name = "voxcpm"
    label = "VoxCPM2"
    languages = frozenset({"en"})
    transcript = True

    def __init__(self):
        self.calls, self.prepared = [], 0
        self.state = "idle"
        self.at_work = asyncio.Event()
        self.go_on = asyncio.Event()
        self.go_on.set()

    def status(self):
        return self.state

    async def prepare(self):
        self.prepared += 1
        self.state = "ready"

    async def synthesize(self, text, lang, reference, params):
        self.calls.append((text, lang, reference, params))
        self.at_work.set()
        await self.go_on.wait()
        return await super().synthesize(text, lang, reference, params)


class Engine(server.Server):
    def __init__(self, root):
        self.lines = io.BytesIO()
        super().__init__(self.lines, {}, root)
        self.device = {"backend": "cuda", "name": "RTX 4070", "vram_gb": 12.0}

    def ask(self, rid, name, **params):
        self.on_line(json.dumps({"id": rid, "method": name, "params": params}).encode())
        return max(self._requests, key=lambda task: int(task.get_name().rpartition("-")[2]))

    async def done(self):
        while self._requests:
            await asyncio.wait(list(self._requests))

    async def answered(self):
        await self.done()
        await self.flush()
        said = [json.loads(line) for line in self.lines.getvalue().decode().splitlines()]
        return {m["id"]: m for m in said if "id" in m}, [m["data"] for m in said if m.get("event") == "block.state"]


@pytest.fixture
def run(tmp_path, monkeypatch):
    config.DataDir(tmp_path / "data").ensure()
    monkeypatch.setattr(tts, "_ACTIVE", [None])
    monkeypatch.setattr(tts, "_HOLDER", [None])
    monkeypatch.setattr(tts, "WATCHERS", set())
    monkeypatch.setattr(block, "_FOLLOWED", [None])
    monkeypatch.setattr(block, "_TOLD", [None])
    monkeypatch.setattr(block, "_NO_ROOM", {})
    monkeypatch.setattr(aio, "_loop", None)
    monkeypatch.setattr(aio, "_loop_thread", None)

    def go(body):
        async def main():
            voice = Voice()
            monkeypatch.setattr(backends, "_BACKENDS", [voice])
            return await asyncio.wait_for(body(Engine(tmp_path / "data"), voice), 30)

        return asyncio.run(main())

    return go


@pytest.fixture
def clip(tmp_path):
    """As it arrives: the clip's own time is gone, the transcript still names it."""
    wav = tmp_path / "reference.wav"
    sf.write(wav, [0.0] * 24000, 24000)
    side = {"version": 3, "sig": [1, wav.stat().st_size], "start": 0.0, "end": 1.0, "text": "hi", "asr": "omniasr"}
    reflang.sidecar_path(wav).write_text(json.dumps(side), encoding="utf-8")
    return wav


def asked(clip, tmp_path, **more):
    how = {"temperature": 0.6, "quality": "fast", "duration_factor": 1.25, "first": True, "style": "sad"}
    given = {"backend": "voxcpm", "text": "Hello.", "lang": "en", "reference": str(clip), "params": how}
    return {**given, "out": str(tmp_path / "out.wav"), **more}


def test_a_block_is_made_as_asked(run, clip, tmp_path):
    async def body(engine, voice):
        engine.ask("7", "block.synth", **asked(clip, tmp_path))
        answers, _ = await engine.answered()
        return answers["7"]["result"], voice

    result, voice = run(body)
    assert result["path"] == str(tmp_path / "out.wav")
    assert (result["duration_s"], result["device"]) == (0.4, "RTX 4070")
    assert sf.info(result["path"]).samplerate == 24000
    text, lang, reference, params = voice.calls[0]
    assert (text, lang, reference) == ("Hello.", "en", str(clip))
    assert (params.temperature, params.quality, params.duration_factor) == (0.6, "fast", 1.25)
    assert (params.first, params.style, params.reference_text, params.timbre) == (True, "sad", None, None)
    assert voice.prepared == 1
    told = reflang.read_sidecar(clip)
    assert told is not None
    assert told["text"] == "hi"
    assert "asr" not in told


def test_the_words_come_from_the_host(run, clip, tmp_path, monkeypatch):
    for name in ("prepare", "read", "pieces", "_fetch"):
        monkeypatch.setattr(normox, name, lambda *_: pytest.fail("Normox is the host's work"))

    async def body(engine, voice):
        await normox.update(engine)
        engine.ask("7", "block.synth", **asked(clip, tmp_path, text="Bab 2."))
        answers, _ = await engine.answered()
        return answers["7"], voice

    answer, voice = run(body)
    assert "result" in answer
    assert [text for text, *_ in voice.calls] == ["Bab 2."]


def test_a_model_without_room_on_the_card_goes_back_to_it_later(run, clip, tmp_path, monkeypatch):
    async def body(engine, voice):
        voice.cpu, voice.again = True, 0

        async def again():
            voice.cpu, voice.again = False, voice.again + 1

        voice.on_cpu, voice.try_card_again = lambda: voice.cpu, again
        tried = []
        for rid, wait in enumerate([300.0, 300.0, 0.0, 0.0]):
            monkeypatch.setattr(block, "CARD_AGAIN_S", wait)
            engine.ask(str(rid), "block.synth", **asked(clip, tmp_path))
            await engine.done()
            tried.append(voice.again)
        answers, _ = await engine.answered()
        return tried, [answers[str(rid)]["result"]["device"] for rid in range(4)]

    assert run(body) == ([0, 0, 1, 1], ["cpu", "cpu", "RTX 4070", "RTX 4070"])


def test_the_voice_models_find_the_transcript_that_came_with_the_clip(run, clip, tmp_path):
    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path))
        await engine.answered()
        return await clone.VOXCPM._prompt(str(clip), "en", voice.calls[0][3])

    assert run(body) == {"ref": clip, "ref_text": "hi", "start": 0.0, "end": 1.0}


def test_the_sidecar_is_left_alone_once_it_fits(clip):
    assert block._transcript_fits(clip)
    side = reflang.sidecar_path(clip)
    before = side.stat().st_mtime_ns
    assert block._transcript_fits(clip)
    assert side.stat().st_mtime_ns == before


@pytest.mark.parametrize("spoilt", ["gone", "of another clip", "no JSON"])
def test_a_clip_without_its_transcript_is_refused(run, clip, tmp_path, spoilt):
    side = reflang.sidecar_path(clip)
    if spoilt == "gone":
        side.unlink()
    else:
        side.write_text('{"sig": [1, 2]}' if spoilt == "of another clip" else "{", encoding="utf-8")

    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path))
        answers, _ = await engine.answered()
        assert voice.calls == []
        assert not tts.is_busy()
        return answers["1"]["error"]["code"]

    assert run(body) == "bad_request"


@pytest.mark.parametrize(
    "more",
    [
        {"lang": "/../../../voices/anna/reference"},
        {"lang": "en/../x"},
        {"lang": "..\\\\x"},
        {"lang": "en\n"},
        {"lang": "e" * 40},
        {"lang": ["en"]},
        {"backend": "../voxcpm"},
        {"params": "best"},
        {"params": {"quality": "../best"}},
        {"params": {"style": "../sad"}},
        {"params": {"style": ["sad"]}},
        {"params": {"reference_text": {"a": 1}}},
        {"params": {"temperature": float("nan")}},
        {"params": {"duration_factor": 1e9}},
        {"timbre": 5},
    ],
)
def test_no_word_of_a_host_leads_to_another_file(run, clip, tmp_path, more):
    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path, **more))
        answers, _ = await engine.answered()
        assert voice.calls == []
        return answers["1"]["error"]["code"]

    assert run(body) in ("bad_request", "not_ready")


@pytest.mark.parametrize("lang", ["en", "yue", "zh-CN", "pt-BR"])
def test_a_language_is_letters_and_hyphens(run, clip, tmp_path, lang):
    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path, lang=lang))
        await engine.answered()
        return voice.calls[0][1]

    assert run(body) == lang


def test_a_cancel_right_behind_its_block_is_not_lost(run, clip, tmp_path, monkeypatch):
    async def body(engine, voice):
        voice.go_on.clear()
        slow = asyncio.Event()

        async def run_io(fn, *args, **kwargs):  # the first request is held up in the thread pool
            if fn == engine._data_folder_there and not slow.is_set():
                slow.set()
                await asyncio.sleep(0.2)
            return fn(*args, **kwargs)

        monkeypatch.setattr(server.aio, "run_io", run_io)
        engine.ask("1", "block.synth", **asked(clip, tmp_path))
        engine.ask("2", "block.cancel", id="1")
        async with asyncio.timeout(5):
            return (await engine.answered())[0]["1"]["error"]["code"]

    assert run(body) == "cancelled"


def test_one_block_at_a_time(run, clip, tmp_path):
    async def body(engine, voice):
        voice.go_on.clear()
        engine.ask("1", "block.synth", **asked(clip, tmp_path))
        await voice.at_work.wait()
        await asyncio.wait([engine.ask("2", "block.synth", **asked(clip, tmp_path))])
        voice.go_on.set()
        answers, _ = await engine.answered()
        assert "result" in answers["1"]
        return answers["2"]["error"]

    error = run(body)
    assert (error["code"], error["reason"]) == ("busy", "receiver")


def test_cancelling_frees_the_slot(run, clip, tmp_path):
    async def body(engine, voice):
        voice.go_on.clear()
        engine.ask("1", "block.synth", **asked(clip, tmp_path))
        await voice.at_work.wait()
        engine.ask(2, "block.cancel", id="nobody")
        engine.ask(3, "block.cancel", id="1")
        answers, _ = await engine.answered()
        assert not tts.is_busy()
        assert block._AT_WORK == {}
        return answers

    answers = run(body)
    assert answers["1"]["error"]["code"] == "cancelled"
    assert answers[2]["result"] == answers[3]["result"] == {}


def test_quitting_does_not_wait_for_a_block(run, clip, tmp_path, monkeypatch):
    async def nothing():
        return None

    async def body(engine, voice):
        voice.go_on.clear()
        engine.ask("1", "block.synth", **asked(clip, tmp_path))
        await voice.at_work.wait()
        async with asyncio.timeout(5):
            await engine.close()
        assert not tts.is_busy()

    monkeypatch.setattr(server, "_stop_workers", nothing)
    monkeypatch.setattr(server.aio, "_closing", [False])
    run(body)


def test_the_state_is_told_when_it_changes(run, clip, tmp_path):
    async def body(engine, voice):
        engine.ask("1", "block.state")
        await engine.done()
        engine.ask("2", "block.synth", **asked(clip, tmp_path))
        await engine.done()
        with tts.holding("book"):
            pass
        voice.state = "paused"
        tts._changed()
        tts._changed()
        answers, told = await engine.answered()
        return answers["1"]["result"], told

    first, told = run(body)
    models = [[(m["id"], m["status"]) for m in s["models"]] for s in told]
    assert first == {"device": "RTX 4070", "models": [{"id": "voxcpm", "status": "idle"}], "busy": False}
    assert models == [[("voxcpm", "ready")]] * 3 + [[("voxcpm", "paused")]]
    assert [s["busy"] for s in told] == [False, True, False, False]


def test_none_in_commercial_mode(run, clip, tmp_path):
    licence.load(7)

    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path))
        return (await engine.answered())[0]["1"]["error"]

    error = run(body)
    assert (error["code"], error["reason"]) == ("bad_request", "commercial")
