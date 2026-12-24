import ast
import asyncio
import io
import json
import time
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import aio, backends, block, config, licence, normox, reflang, rvc, server, tts
from mimvox_engine.backends import SynthParams, clone, omnivoice_text
from test_book import Backend

WORKER = Path(block.__file__).with_name("backends") / "omnivoice_worker.py"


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
    given = {
        "backend": "voxcpm",
        "text": "Hello.",
        "lang": "en",
        "reference": str(clip),
        "params": how,
        "commercial": True,
    }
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


def told_of(clip, **more):
    side = {"version": 3, "sig": [1, clip.stat().st_size], "start": 0.0, "end": 1.0, "text": "hi", **more}
    reflang.sidecar_path(clip).write_text(json.dumps(side), encoding="utf-8")


@pytest.mark.parametrize(
    "more",
    [
        {"version": 2},
        {"start": "0.0"},
        {"start": True},
        {"start": -1.0},
        {"end": "SECRET " * 100},
        {"end": float("nan")},
        {"end": float("inf")},
        {"end": 10**400},
        {"end": 0.0},
        {"end": None},
        {"text": ["SECRET"]},
        {"text": ""},
        {"text": "SECRET " * 1000},
        {"language": ["SECRET"]},
        {"language": "SECRET " * 100},
        {"more": "SECRET " * 10000},
    ],
)
@pytest.mark.parametrize("fits", [False, True])
def test_a_transcript_no_mimvox_writes_is_refused(run, clip, tmp_path, caplog, more, fits):
    st = clip.stat()
    told_of(clip, **more, **({"sig": [st.st_mtime_ns, st.st_size]} if fits else {}))

    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path))
        answers, _ = await engine.answered()
        assert voice.calls == []
        return answers["1"]["error"]["code"]

    assert run(body) == "bad_request"
    assert "SECRET" not in caplog.text


def test_the_version_of_a_transcript_is_the_one_its_worker_writes():
    assert f"\nSIDECAR_VERSION = {reflang.SIDECAR_VERSION}\n" in WORKER.read_text(encoding="utf-8")


def test_what_a_clip_says_is_not_logged(clip):
    tree = ast.parse(WORKER.read_text(encoding="utf-8"))
    tree.body = [node for node in tree.body if isinstance(node, ast.FunctionDef) and node.name == "_reference"]
    logged = []
    worker = {
        "json": json,
        "time": time,
        "SIDECAR_VERSION": 3,
        "REF_MAX_S": 12.0,
        "_log": logged.append,
        "_sig": lambda _ref: ["reference.wav", 1, 2],
        "_sidecar": lambda ref: ref.with_name("none.json"),
        "_load_mono": lambda _ref: (np.zeros(24000), 24000),
        "_omniasr_for": lambda _ref: None,
        "_heartbeat": lambda: None,
        "_transcribe": lambda *_: ([(0.0, 1.0, "SECRET")], "en"),
        "_write_sidecar": lambda *_: None,
    }
    exec(compile(tree, str(WORKER), "exec"), worker)
    assert worker["_reference"](clip)[2] == "SECRET"
    assert len(logged) == 1
    assert "SECRET" not in logged[0]


def test_an_unknown_model_is_not_written_down_whole(run, clip, tmp_path, caplog):
    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path, backend="x" * 1_000_000))
        return (await engine.answered())[0]["1"]["error"]

    error = run(body)
    assert error["code"] == "not_ready"
    assert len(json.dumps(error)) < 300
    assert len(caplog.text) < 2000


@pytest.mark.parametrize("which", ["reference", "timbre"])
@pytest.mark.parametrize(("rate", "channels", "seconds"), [(8000, 1, 601), (48000, 2, 301)])
def test_a_clip_longer_than_any_of_mimvox_is_refused_unread(
    run, clip, tmp_path, monkeypatch, which, rate, channels, seconds
):
    long = tmp_path / "long.wav"
    with sf.SoundFile(long, "w", rate, channels, format="WAV", subtype="PCM_U8") as fh:
        for _ in range(seconds):
            fh.write(np.zeros((rate, channels), np.int16))
    told_of(long)
    monkeypatch.setattr(sf, "read", lambda *_, **__: pytest.fail("read"))

    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path, **{which: str(long)}))
        answers, _ = await engine.answered()
        assert voice.calls == []
        return answers["1"]["error"]["code"]

    assert run(body) == "bad_request"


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
    idle = [{"id": "voxcpm", "status": "idle"}]
    assert first == {"device": "RTX 4070", "models": idle, "busy": False, "converts": "missing"}
    assert models == [[("voxcpm", "ready")]] * 3 + [[("voxcpm", "paused")]]
    assert [s["busy"] for s in told] == [False, True, False, False]


@pytest.mark.parametrize("own", [None, 7])
def test_a_commercial_block_uses_nothing_that_is_not_for_commercial_use(run, clip, tmp_path, own):
    licence.load(own)

    async def body(engine, voice):
        for rid, commercial in (("1", True), ("2", False), ("3", None), ("4", "no")):
            engine.ask(rid, "block.synth", **asked(clip, tmp_path, commercial=commercial))
            await engine.done()
        voice.component = "omnivoice"
        engine.ask("5", "block.synth", **asked(clip, tmp_path))
        return (await engine.answered())[0], [params.auto_stress for *_, params in voice.calls]

    answers, stress = run(body)
    assert stress == [False, True]
    assert [answers[rid]["error"]["code"] for rid in ("3", "4", "5")] == ["bad_request"] * 3
    assert "commercial" not in (answers[rid]["error"].get("reason") for rid in ("3", "4"))
    assert answers["5"]["error"]["reason"] == "commercial"


@pytest.mark.parametrize("auto", [True, False])
def test_the_stress_dictionary_of_this_computer_is_not_used_for_a_commercial_block(tmp_path, monkeypatch, auto):
    monkeypatch.setenv("MIMVOX_STRESS_AUTO", "all")
    monkeypatch.setattr(omnivoice_text._stress, "_load", lambda: {"there": True})
    monkeypatch.setattr(omnivoice_text._stress, "_stress_of", lambda _trie, word: word.index("и"))
    asked = []

    async def call(op, params, **_):
        asked.append(params)
        return {}

    async def ready(*_):
        return {}

    voice = clone.ZONOS
    monkeypatch.setattr(voice, "_status", "ready")
    for name, instead in (("_call", call), ("_ensure_loaded", ready), ("_prompt", ready)):
        monkeypatch.setattr(voice, name, instead)
    params = SynthParams(tmp_path / "a.wav", auto_stress=auto)
    asyncio.run(voice.synthesize("Привітання", "uk", "clip.wav", params))
    said = omnivoice_text.normalize("помилка", "uk", backend="zonos", auto_stress=asked[0].get("auto_stress", True))
    assert (said != "помилка") is auto


class Converter:
    def __init__(self, fail=None, crowds=None):
        self.asked, self.fail, self.crowds = [], fail, crowds
        self.holds_received = False

    async def convert_received(self, src, dst, voice, index_rate, pitch):
        self.asked.append((voice.name, index_rate, pitch))
        self.holds_received = True
        if self.crowds is not None:
            self.crowds.state = "idle"
        if self.fail is not None:
            raise self.fail
        dst.write_bytes(src.read_bytes() + b"anna")

    async def forget_received(self):
        self.holds_received = False


def no_memory():
    error = rvc.RvcError("no memory")
    error.memory = True
    return error


@pytest.mark.parametrize(
    ("how", "told"),
    [
        ("fine", {"converted": True}),
        ("no memory", {"converted": False, "trouble": "memory"}),
        ("fails", {"converted": False, "trouble": "failed"}),
        ("not here", {"converted": False, "trouble": "voice"}),
        ("one of two", {"converted": True, "trouble": "memory"}),
    ],
)
def test_a_block_gets_the_sound_of_the_host_s_voice(run, clip, tmp_path, monkeypatch, how, told):
    async def body(engine, voice):
        monkeypatch.setattr(voice, "loaded", lambda: voice.state == "ready", raising=False)
        fail = {"no memory": no_memory(), "fails": rvc.RvcError("no")}.get(how)
        worker = Converter(fail, voice if how == "one of two" else None)
        monkeypatch.setattr(rvc, "_WORKER", worker)
        monkeypatch.setattr(rvc, "get", lambda _: worker)
        sent = tmp_path / "abc.voice"
        if how != "not here":
            sent.touch()
        convert = {"voice": str(sent), "index_rate": 0.3, "pitch": -2}
        engine.ask("1", "block.synth", **asked(clip, tmp_path, convert=convert))
        await engine.done()
        engine.ask("2", "block.forget")
        answers, _ = await engine.answered()
        assert not worker.holds_received
        assert worker.asked == ([] if how == "not here" else [("abc.voice", 0.3, -2)])
        return answers["1"]["result"]

    result = run(body)
    assert {k: v for k, v in result.items() if k in ("converted", "trouble")} == told
    made = Path(result["path"]).read_bytes()
    assert made.startswith(b"RIFF")
    assert made.endswith(b"anna") == told["converted"]
    assert not list(tmp_path.glob("*-converted.wav"))


@pytest.mark.parametrize("convert", ["x", {}, {"voice": 5}, {"voice": "a.voice", "index_rate": 7}])
def test_a_conversion_that_makes_no_sense_is_refused(run, clip, tmp_path, convert):
    async def body(engine, voice):
        engine.ask("1", "block.synth", **asked(clip, tmp_path, convert=convert))
        answers, _ = await engine.answered()
        assert voice.calls == []
        return answers["1"]["error"]["code"]

    assert run(body) == "bad_request"


def test_the_voices_of_a_host_are_gone_after_the_end(run, clip, tmp_path, monkeypatch):
    async def nothing():
        return None

    async def body(engine, voice):
        left = tmp_path / "data" / "tmp" / "receiver" / "1"
        left.mkdir(parents=True)
        (left / "abc.voice").touch()
        await engine.close()
        assert not left.parent.exists()

    monkeypatch.setattr(server, "_stop_workers", nothing)
    monkeypatch.setattr(server.aio, "_closing", [False])
    run(body)
