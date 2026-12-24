import asyncio
import json
import stat
import subprocess
import sys

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import aio, lanes, licence, receivers, rvc, workerproc
from mimvox_engine.backends import SynthParams
from mimvox_engine.registry import EngineError
from test_lanes import Voice

CODE = "0123456789ABCDEFGHJKMNPQRS"
LINE = f"mimvox://192.168.0.7:7862/{CODE}"
PLACE = "mimvox://192.168.0.7:7862"
NUMBER = 427193

LINK = r"""
import json, struct, sys, wave
from pathlib import Path

data = Path(sys.argv[sys.argv.index("--data-dir") + 1])


def say(**msg):
    print(json.dumps(msg), flush=True)


def speech(path, text, seconds=2.0, rate=24000, channels=1):
    with wave.open(path, "wb") as out:
        out.setparams((channels, 2, rate, 0, "NONE", ""))
        out.writeframes(struct.pack("<h", 99) * int(seconds * rate) * channels)
    with open(path, "ab") as fh:
        fh.write(("far:" + text).encode())


def note(msg):
    with (data / "link.log").open("a", encoding="utf-8") as fh:
        fh.write(json.dumps(msg) + "\n")


state = {"event": "state", "connected": True, "name": "studio", "app": "1", "system": "Linux", "device": "RTX",
         "models": [{"id": "chatterbox", "status": "ready"}], "busy": False}
if (data / "converts").exists():
    state["converts"] = (data / "converts").read_text(encoding="utf-8")
first = json.loads(sys.stdin.readline())
note({**first, "argv": sys.argv[1:]})
say(event="ready")
if "0000" in first["address"]:
    say(event="state", connected=False, reason="busy", by="anna")
else:
    say(**state)
hung = None
for line in sys.stdin:
    msg = json.loads(line)
    note(msg)
    if msg["op"] == "quit":
        break
    if msg["op"] == "cancel":
        if hung == msg["id"]:
            say(id=hung, ok=False, code="cancelled", error="cancelled")
        continue
    if msg["op"] == "voice":
        if not (data / "hold").exists():
            say(id=msg["id"], ok=True, result={"sha256": Path(msg["path"]).read_text(encoding="utf-8")})
        continue
    if msg["op"] == "forget":
        say(id=msg["id"], ok=True, result={})
        continue
    text = msg["text"]
    if text == "die":
        sys.exit(1)
    if text == "third time":
        sent = (data / "link.log").read_text(encoding="utf-8").count('"text": "third time"')
    if text == "hang" or (text == "third time" and sent < 3):
        hung = msg["id"]
        continue
    if text in ("lost", "busy", "bad_request", "no_memory"):
        say(id=msg["id"], ok=False, code=text, error=text)
        continue
    if text == "leave":
        say(**{**state, "device": "", "models": []})
        say(event="state", connected=False, reason="lost")
        say(id=msg["id"], ok=False, code="lost", error="lost")
        continue
    if text == "back":
        gone = {"event": "state", "connected": False, "reason": "lost"}
        failed = {"id": msg["id"], "ok": False, "code": "lost", "error": "lost"}
        print("".join(json.dumps(m) + "\n" for m in (gone, failed, state)), end="", flush=True)
        continue
    odd = {"empty": {"seconds": 0}, "endless": {"seconds": 300}, "rate": {"rate": 100}, "channels": {"channels": 9},
           "too long": {"seconds": 601, "rate": 8000}, "too many": {"seconds": 400, "rate": 96000},
           "a long sentence " * 20: {"seconds": 0.1}}
    speech(msg["out"], text, **odd.get(text, {}))
    if text == "no sound":
        Path(msg["out"]).write_bytes(b"RIFF, or so it says")
    if text == "no file":
        Path(msg["out"]).unlink()
    convert = {"converted": text not in ("memory", "voice"), "trouble": text} if "convert" in msg else {}
    took = {"cold: ages": 1e308, "cold: less than nothing": -5.0, "cold: words": "0.1", "cold: true": True}
    say(id=msg["id"], ok=True, result={"path": msg["out"], "duration_s": 1e308, "elapsed_s": took.get(text, 0.1),
                                          "device": "cpu" if text == "no room" else "RTX", **convert})
"""


class Ctx:
    def __init__(self, root):
        self.data_dir = str(root)
        self.runtime = {"device": {"backend": "cpu"}}
        self.told = []
        self.news = asyncio.Event()

    def emit(self, event, data, job=None):
        assert (event, job) == ("receivers", None)
        self.told.append(json.loads(json.dumps(data)))
        self.news.set()

    async def until(self, wanted):
        """The first receiver once it is as ``wanted``."""
        async with asyncio.timeout(30):
            while not (self.told and self.told[-1]["receivers"] and wanted(self.told[-1]["receivers"][0])):
                self.news.clear()
                await self.news.wait()
        return self.told[-1]["receivers"][0]


@pytest.fixture
def run(tmp_path, monkeypatch):
    licence.load(NUMBER)
    program = tmp_path / "link.py"
    program.write_text(LINK, encoding="utf-8")
    monkeypatch.setenv("MIMVOX_LINK", str(program))
    monkeypatch.setattr(aio, "_loop", None)
    monkeypatch.setattr(aio, "_loop_thread", None)
    monkeypatch.setattr(receivers, "_argv", lambda p, d: [sys.executable, p, "--data-dir", str(d), "link"])

    def go(body):
        async def main():
            aio.bind_loop(asyncio.get_running_loop())
            ours = receivers.Receivers()
            where = lanes.Lanes()
            monkeypatch.setattr(receivers, "RECEIVERS", ours)
            monkeypatch.setattr(receivers, "LANES", where)
            ctx = Ctx(tmp_path)
            try:
                await ours.start(ctx)
                return await body(ctx, where)
            finally:
                await ours.close()

        return asyncio.run(asyncio.wait_for(main(), 60))

    return go


def log(tmp_path):
    return [json.loads(line) for line in (tmp_path / "link.log").read_text(encoding="utf-8").splitlines()]


def connected(r):
    return r["connected"]


async def make(where, tmp_path, text, voice=None):
    out = tmp_path / "out.wav"
    await where.synthesize(voice or Voice(work=0.0), text, "en", str(tmp_path / "reference.wav"), SynthParams(out))
    made = out.read_bytes()
    return made[made.rfind(b"far:") :].decode() if made.startswith(b"RIFF") else made.decode()


@pytest.mark.parametrize(
    ("line", "place"),
    [
        (LINE, PLACE),
        (f"  MIMVOX://192.168.0.7/{CODE.lower()}\n", PLACE),
        (f"mimvox://Studio.local:9000/{CODE[:5]}-{CODE[5:12]} {CODE[12:]}", "mimvox://studio.local:9000"),
        (f"mimvox://[fe80::1]:7862/{CODE}", "mimvox://[fe80::1]:7862"),
        (f"mimvox://pc/{'o1234 56789 abcde fghjk mnpqrs'}", "mimvox://pc:7862"),
        ("mimvox-card://1", "mimvox-card://1"),
        (CODE, ""),
        (" o1234 56789-abcde fghjk mnpqrs\n", ""),
    ],
)
def test_the_line_of_a_receiver(line, place):
    assert receivers.parse(line)[1] == place


@pytest.mark.parametrize(
    "line",
    [
        None,
        "",
        "192.168.0.7",
        PLACE,
        f"{PLACE}/",
        f"{PLACE}/{CODE}0",
        CODE[:-1],
        f"U{CODE[1:]}",
        f"mimvox://:7862/{CODE}",
        f"http://a/{CODE}",
        f"mimvox://a:0/{CODE}",
        f"mimvox://a:70000/{CODE}",
        f"{PLACE}/U{CODE[1:]}",
        "mimvox-card://x",
    ],
)
def test_a_line_that_is_none(line):
    with pytest.raises(EngineError) as refused:
        receivers.parse(line)
    assert (refused.value.code, refused.value.reason) == ("bad_request", "address")


def test_added_changed_kept_and_removed(run, tmp_path):
    async def body(ctx, where):
        first = await receivers.receivers_add(ctx, {"address": LINE})
        assert first["cards"] == []
        assert [(r["address"], r["on"]) for r in first["receivers"]] == [(PLACE, True)]
        rid = first["receivers"][0]["id"]
        there = await ctx.until(connected)
        assert there == {
            "id": rid,
            "address": PLACE,
            "name": "studio",
            "on": True,
            "connected": True,
            "reason": None,
            "by": None,
            "system": "Linux",
            "device": "RTX",
            "models": [{"id": "chatterbox", "status": "ready"}],
            "busy": False,
            "blocks": 0,
            "speech_s": 0.0,
            "trained_voices": True,
            "converting": "old",
        }
        assert where.width(Voice(), "en") == 3

        kept = tmp_path / "receivers.json"
        assert CODE in kept.read_text(encoding="utf-8")

        off = await receivers.receivers_set(ctx, {"id": rid, "on": False, "name": " Attic "})
        assert [(r["name"], r["on"], r["connected"], r["reason"]) for r in off["receivers"]] == [
            ("Attic", False, False, None)
        ]
        assert where.width(Voice(), "en") == 1
        assert where.receivers == []

        again = await receivers.receivers_add(ctx, {"address": LINE[:-1] + "T"})
        assert [(r["id"], r["name"], r["on"]) for r in again["receivers"]] == [(rid, "Attic", True)]
        await ctx.until(connected)
        assert log(tmp_path)[-1]["address"].endswith("T")

        with pytest.raises(EngineError) as unknown:
            await receivers.receivers_remove(ctx, {"id": "nobody"})
        assert unknown.value.code == "not_found"
        assert (await receivers.receivers_remove(ctx, {"id": rid}))["receivers"] == []
        assert json.loads(kept.read_text(encoding="utf-8")) == {"receivers": []}
        assert CODE not in json.dumps(ctx.told)

    run(body)


def test_a_code_alone_is_the_same_receiver_as_its_address(run, tmp_path):
    async def body(ctx, _where):
        def shown(told):
            return [(r["address"], r["name"]) for r in told["receivers"]]

        first = await receivers.receivers_add(ctx, {"address": f"{CODE[:5]}-{CODE[5:].lower()}"})
        assert shown(first) == [("", "")]
        rid = first["receivers"][0]["id"]
        await ctx.until(connected)
        assert log(tmp_path)[-1]["address"] == CODE
        assert shown(receivers.RECEIVERS.listed()) == [("", "studio")]
        for line in (LINE, CODE):
            told = await receivers.receivers_add(ctx, {"address": line})
            assert [r["id"] for r in told["receivers"]] == [rid]
            assert told["receivers"][0]["address"] == PLACE
        await ctx.until(connected)
        assert log(tmp_path)[-1]["address"] == LINE
        assert CODE not in json.dumps(ctx.told)
        told = await receivers.receivers_add(ctx, {"address": CODE[:-1] + "T"})
        assert len(told["receivers"]) == 2

    run(body)


def test_those_kept_connect_at_the_start(run, tmp_path):
    kept = [{"id": "a1", "address": LINE, "name": "", "on": True}, {"id": "b2", "address": "nonsense", "on": True}]
    (tmp_path / "receivers.json").write_text(json.dumps({"receivers": kept}), encoding="utf-8")

    async def body(ctx, where):
        assert (await ctx.until(connected))["id"] == "a1"
        assert len(receivers.RECEIVERS.found) == 1

    run(body)
    first = log(tmp_path)[0]
    assert first["address"] == LINE
    assert not any(CODE in arg for arg in first["argv"])


@pytest.mark.parametrize("content", ["", "[]", "{", '{"receivers": 3}', '{"receivers": [{}]}'])
def test_a_spoilt_file_is_an_empty_list(run, tmp_path, content):
    (tmp_path / "receivers.json").write_text(content, encoding="utf-8")

    async def body(ctx, where):
        assert (await receivers.receivers_list(ctx, {}))["receivers"] == []

    run(body)


def test_what_cannot_be_kept_is_not_begun(run, monkeypatch):
    def full(path, wanted):
        raise OSError(28, "No space left on device")

    async def body(ctx, where):
        monkeypatch.setattr(receivers, "_write", full)
        with pytest.raises(OSError, match="No space"):
            await receivers.receivers_add(ctx, {"address": LINE})
        assert (await receivers.receivers_list(ctx, {}))["receivers"] == []

    run(body)


def test_one_added_while_the_list_is_read_does_not_double(run, tmp_path):
    kept = {"receivers": [{"id": "a1", "address": LINE, "name": "", "on": True}]}
    (tmp_path / "receivers.json").write_text(json.dumps(kept), encoding="utf-8")

    async def body(ctx, where):
        ours = receivers.Receivers()
        reading = asyncio.ensure_future(ours.start(ctx))
        await asyncio.sleep(0)
        await ours.add(ctx, LINE.replace("0.7", "0.8"))
        await reading
        assert [r.place for r in ours.found] == [PLACE, PLACE.replace("0.7", "0.8")]
        await ours.close()

    run(body)
    assert len(json.loads((tmp_path / "receivers.json").read_text(encoding="utf-8"))["receivers"]) == 2


def test_a_receiver_in_use_tells_by_whom(run):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": f"{PLACE}/0000{CODE[4:]}"})
        said = await ctx.until(lambda r: r["reason"] == "busy")
        assert (said["connected"], said["by"]) == (False, "anna")
        assert where.width(Voice(), "en") == 1

    run(body)


def test_one_that_left_keeps_the_name_of_its_card(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        await make(where, tmp_path, "leave", Voice(work=0.0, cpu=True))
        gone = await ctx.until(lambda r: r["reason"] == "lost")
        assert (gone["connected"], gone["device"]) == (False, "RTX")

    run(body)


def test_a_block_goes_there_and_back(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        voice = Voice(cpu=True)
        params = SynthParams(tmp_path / "s.wav", 0.6, "fast", 1.25, reference_text="hi", style="sad", timbre="t.wav")
        await where.synthesize(voice, "Hello.", "EN", str(tmp_path / "reference.wav"), params)
        assert voice.calls == []
        assert (tmp_path / "s.wav").read_bytes().endswith(b"far:Hello.")
        said = await ctx.until(lambda r: r["blocks"] == 1 and not r["busy"])
        assert said["speech_s"] == 2.0
        assert any(told["receivers"] and told["receivers"][0]["busy"] for told in ctx.told)

    run(body)
    sent = log(tmp_path)[1]
    out = sent.pop("out")
    assert out != str(tmp_path / "s.wav")
    assert sent == {
        "id": sent["id"],
        "op": "synth",
        "backend": "chatterbox",
        "text": "Hello.",
        "lang": "en",
        "commercial": True,
        "reference": str(tmp_path / "reference.wav"),
        "params": {
            "temperature": 0.6,
            "quality": "fast",
            "duration_factor": 1.25,
            "first": False,
            "reference_text": "hi",
            "style": "sad",
        },
        "timbre": "t.wav",
    }


def test_only_this_user_can_read_the_codes(tmp_path):
    kept = tmp_path / "receivers.json"
    for name in ("one", "two"):
        receivers._write(kept, [receivers.Saved("1", LINE, name)])
        assert [s.name for s in receivers._read(kept)] == [name]
        if sys.platform == "win32":
            listed = subprocess.run(["icacls", str(kept)], capture_output=True, text=True, check=True).stdout
            assert listed.count(":(") == 1, listed
            assert ":(F)" in listed
        else:
            assert stat.S_IMODE(kept.stat().st_mode) == 0o600


@pytest.mark.parametrize("how", ["lost", "busy", "bad_request", "no_memory", "die", "leave"])
def test_what_fails_there_is_made_here(run, tmp_path, how):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, how, Voice(work=0.0, cpu=True)) == f"host:{how}"
        lane = where.receivers[0]
        assert lane.resting() == (how not in ("bad_request", "lost", "leave", "die"))
        assert lane.connected == (how not in ("lost", "leave", "die"))
        if how == "die":
            assert (await ctx.until(connected))["blocks"] == 0
            assert sum("address" in msg for msg in log(tmp_path)) == 2

    run(body)


def test_a_receiver_without_room_on_its_card_counts_as_one_without_a_card(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        voice, lane, seen = Voice(work=9.0, cpu=True), where.receivers[0], []
        for text in ("fine", "no room", "fine"):
            assert await make(where, tmp_path, text, voice) == f"far:{text}"
            seen.append((lane.on_card(voice), where.width(voice, "en")))
        return seen

    assert run(body) == [(True, 2), (False, 3), (True, 2)]


def test_a_receiver_that_is_back_at_once_is_not_taken_for_lost(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, "back", Voice(work=0.0, cpu=True)) == "host:back"
        assert where.receivers[0].connected

    run(body)


@pytest.mark.parametrize("text", ["no sound", "no file", "rate", "channels", "too long", "too many"])
def test_sound_that_is_broken_is_made_here(run, tmp_path, text):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, text, Voice(work=0.0, cpu=True)) == f"host:{text}"
        assert where.receivers[0].resting()
        assert ctx.told[-1]["receivers"][0]["blocks"] == 0

    run(body)


def test_a_take_without_sound_is_made_again_and_the_receiver_goes_on_helping(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, "empty", Voice(work=0.0, cpu=True)) == "host:empty"
        assert not where.receivers[0].resting()

    run(body)


@pytest.mark.parametrize("how", ["off", "removed", "another code"])
def test_a_link_closed_while_a_clip_is_written_down_stays_closed(run, tmp_path, monkeypatch, how):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        lane = where.receivers[0]
        first = lane._client

        async def close():
            if how == "off":
                await receivers.receivers_set(ctx, {"id": lane.saved.id, "on": False})
            elif how == "removed":
                await receivers.receivers_remove(ctx, {"id": lane.saved.id})
            else:
                await receivers.receivers_add(ctx, {"address": LINE[:-1] + "T"})

        async def transcript(block, clip):
            await asyncio.shield(asyncio.ensure_future(close()))
            await asyncio.sleep(0.1)

        monkeypatch.setattr(where, "transcript", transcript)
        slow = 1e6 if how == "another code" else 0.05
        try:
            made = await make(where, tmp_path, "Hello.", Voice(work=slow, cpu=True))
            again = first.alive()
        finally:
            await first.close()
        assert (made, again) == ("far:Hello." if how == "another code" else "host:Hello.", False)
        assert sum(msg.get("address") == LINE for msg in log(tmp_path)) == 1

    run(body)


@pytest.mark.parametrize("during", ["the block", "the transcript"])
def test_a_receiver_turned_off_and_on_makes_the_block_it_had(run, tmp_path, monkeypatch, caplog, during):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        lane, asked, written = where.receivers[0], asyncio.Semaphore(0), asyncio.Event()

        async def transcript(block, clip):
            asked.release()
            await written.wait()

        if during == "the transcript":
            monkeypatch.setattr(where, "transcript", transcript)
        text = "Hello." if during == "the transcript" else "third time"
        job = asyncio.ensure_future(make(where, tmp_path, text, Voice(work=1e6, cpu=True)))
        for _ in range(2):
            if during == "the transcript":
                await asked.acquire()
            else:
                await ctx.until(lambda r: r["busy"])
            assert receivers.RECEIVERS.listed()["receivers"][0]["busy"]
            turned, had = len(ctx.told), lane.attempt.task
            await receivers.receivers_set(ctx, {"id": lane.saved.id, "on": False})
            off = [told["receivers"][0] for told in ctx.told[turned:]]
            assert off and not any(r["busy"] for r in off)
            await asyncio.wait({had})
            await receivers.receivers_set(ctx, {"id": lane.saved.id, "on": True})
            await ctx.until(connected)
        written.set()
        assert await job == f"far:{text}"
        assert not lane.resting()

    run(body)
    assert "failed" not in caplog.text


def test_a_block_that_ends_the_link_every_time_is_not_sent_for_ever(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        voice = Voice(work=1e6, cpu=True)
        job = asyncio.ensure_future(make(where, tmp_path, "die", voice))
        for link in (2, 3):
            async with asyncio.timeout(30):
                while sum("address" in msg for msg in log(tmp_path)) < link:
                    ctx.news.clear()
                    await ctx.news.wait()
            await ctx.until(connected)
        assert await make(where, tmp_path, "Next.", voice) == "far:Next."
        assert not job.done()
        job.cancel()
        await asyncio.wait({job})

    run(body)
    assert [msg["text"] for msg in log(tmp_path) if "text" in msg] == ["die", "die", "Next."]


def test_a_link_closed_before_it_starts_stays_closed(run, tmp_path):
    async def body(ctx, where):
        lane = receivers.Receiver(receivers.Saved("a1", LINE), tmp_path)
        lane.open()
        client = lane._client
        await lane.close()
        await asyncio.sleep(0.5)
        started = client.alive()
        await client.close()
        assert not started

    run(body)
    assert not (tmp_path / "link.log").exists()


def test_a_sound_that_is_too_long_is_not_read(tmp_path, monkeypatch):
    made = tmp_path / "made.wav"
    with sf.SoundFile(made, "w", 8000, 1, format="WAV", subtype="IMA_ADPCM") as fh:
        for _ in range(11):
            fh.write(np.zeros(60 * 8000, np.int16))
    monkeypatch.setattr(sf.SoundFile, "read", lambda *_, **__: pytest.fail("read"))
    with pytest.raises(ValueError, match="too long"):
        receivers._check_sound(made)


@pytest.mark.parametrize("text", ["cold: ages", "cold: less than nothing", "cold: words", "cold: true"])
def test_a_receiver_cannot_tell_a_time_that_is_none(run, tmp_path, text):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        lane, learnt = where.receivers[0], []
        lane.learn = lambda block, seconds: learnt.append(seconds)
        for _ in range(2):
            lane.models = {"chatterbox": "idle"}
            assert await make(where, tmp_path, text, Voice(work=0.0, cpu=True)) == f"far:{text}"
        assert len(learnt) == 2
        assert all(0.0 < seconds < 60.0 and seconds is not True for seconds in learnt)
        assert (await ctx.until(lambda r: r["blocks"] == 2))["speech_s"] == 4.0

    run(body)


def test_the_words_of_a_receiver_are_cleaned_and_cut(run):
    long = "\n\x1b[2J" + "a" * 5000
    cut = "[2J" + "a" * 61

    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        lane = where.receivers[0]
        models = [{"id": f"{n}{long}", "status": long} for n in range(500)]
        state = {"event": "state", "connected": True, "name": long, "system": long, "device": long, "models": models}
        lane._heard(lane._client, state)
        said = lane.shown()
        assert (said["name"], said["system"], said["device"]) == (cut, cut, cut)
        assert len(said["models"]) == 32
        assert said["models"][0] == {"id": f"0{cut}"[:64], "status": cut}
        lane._heard(lane._client, {"event": "state", "connected": False, "reason": "busy", "by": long})
        assert (lane.shown()["reason"], lane.shown()["by"]) == ("busy", cut)

    run(body)


@pytest.mark.parametrize("text", ["endless", "a long sentence " * 20])
def test_a_bad_take_of_the_model_is_used_as_one_of_the_host(run, tmp_path, text):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert await make(where, tmp_path, text, Voice(work=0.0, cpu=True)) == f"far:{text}"
        assert not where.receivers[0].resting()

    run(body)


def test_cancelling_reaches_the_link_and_frees_the_lane(run, tmp_path):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        job = asyncio.ensure_future(make(where, tmp_path, "hang", Voice(cpu=True)))
        await ctx.until(lambda r: r["busy"])
        job.cancel()
        await asyncio.wait([job])
        assert job.cancelled()
        lane = where.receivers[0]
        await asyncio.wait({lane.attempt.task} if lane.attempt else {job})
        assert not lane.resting()
        assert await make(where, tmp_path, "Next.", Voice(cpu=True)) == "far:Next."

    run(body)
    assert [m["op"] for m in log(tmp_path)[1:4]] == ["synth", "cancel", "synth"]


def test_a_link_is_not_stopped_to_make_room_for_a_model(run):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        assert where.receivers[0]._client not in workerproc._CLIENTS
        assert "link" not in await workerproc.stop_idle(None)

    run(body)


def keep(tmp_path, *lines, on=True):
    kept = [{"id": f"r{i}", "address": line, "on": on} for i, line in enumerate(lines)]
    (tmp_path / "receivers.json").write_text(json.dumps({"receivers": kept}), encoding="utf-8")


def test_a_build_without_the_link_has_none(run, tmp_path, monkeypatch):
    keep(tmp_path, LINE)

    async def body(ctx, where):
        assert await receivers.receivers_list(ctx, {}) == {"receivers": [], "cards": []}
        with pytest.raises(EngineError) as refused:
            await receivers.receivers_add(ctx, {"address": LINE})
        return refused.value

    monkeypatch.delenv("MIMVOX_LINK")
    assert run(body).code == "not_ready"
    assert not (tmp_path / "link.log").exists()


@pytest.mark.parametrize("kept", [LINE, CODE])
def test_other_computers_need_the_licence(run, tmp_path, kept):
    async def body(ctx, where):
        for asked in (
            receivers.receivers_add(ctx, {"address": LINE}),
            receivers.receivers_add(ctx, {"address": CODE}),
            receivers.receivers_add(ctx, {"address": LINE.replace("0.7", "0.8")}),
            receivers.receivers_set(ctx, {"id": "r0", "on": True}),
            receivers.receivers_set(ctx, {"id": "r0", "on": True, "name": "Attic"}),
        ):
            with pytest.raises(EngineError) as refused:
                await asked
            assert (refused.value.code, refused.value.reason) == ("bad_request", "needs_licence")
        assert where.receivers == []
        assert await make(where, tmp_path, "one", Voice(cpu=True)) == "host:one"
        listed = await receivers.receivers_list(ctx, {})
        named = await receivers.receivers_set(ctx, {"id": "r0", "name": "Attic"})
        off = await receivers.receivers_set(ctx, {"id": "r0", "on": False})
        none = await receivers.receivers_remove(ctx, {"id": "r0"})
        return [listed["receivers"][0], named["receivers"][0], off["receivers"][0]], none["receivers"]

    keep(tmp_path, kept)
    licence.load(None)
    shown, none = run(body)
    assert [(r["on"], r["connected"], r["reason"]) for r in shown] == [
        (True, False, "needs_licence"),
        (True, False, "needs_licence"),
        (False, False, None),
    ]
    assert (shown[1]["name"], none) == ("Attic", [])
    assert not (tmp_path / "link.log").exists()


def test_when_the_licence_ends_the_list_stays_and_the_work_goes_on_here(run, tmp_path):
    async def with_it(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        return await make(where, tmp_path, "one", Voice(cpu=True))

    async def without(ctx, where):
        return await make(where, tmp_path, "two", Voice(cpu=True)), await receivers.receivers_list(ctx, {})

    async def again(ctx, where):
        await ctx.until(connected)
        return await make(where, tmp_path, "three", Voice(cpu=True))

    assert run(with_it) == "far:one"
    kept = (tmp_path / "receivers.json").read_bytes()
    licence.load(None)
    made, listed = run(without)
    assert (made, listed["receivers"][0]["reason"]) == ("host:two", "needs_licence")
    assert (tmp_path / "receivers.json").read_bytes() == kept
    licence.load(NUMBER)
    assert run(again) == "far:three"


@pytest.mark.parametrize("number", [None, NUMBER])
def test_a_second_card_needs_no_licence_and_gets_the_mode(run, tmp_path, number):
    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": "mimvox-card://1"})
        await ctx.until(connected)
        return await make(where, tmp_path, "one", Voice(cpu=True))

    licence.load(number)
    assert run(body) == "far:one"
    first, block = log(tmp_path)[:2]
    assert (first["commercial"], block["commercial"]) == (number, number is not None)


class Converter:
    def __init__(self):
        self.exported = []

    async def export(self, pth, index, out):
        self.exported.append(out)
        out.write_text("hash of anna", encoding="utf-8")


async def two(where, tmp_path, text, worker):
    """Two blocks at once, for a single one is not worth sending a voice."""
    pth = tmp_path / "model.pth"
    if not pth.exists():
        pth.write_bytes(b"x")
    how = [rvc.Conversion(worker, pth, "", 0.3, -2) for _ in range(2)]

    async def one(n):
        params = SynthParams(tmp_path / f"{n}.wav")
        clip = str(tmp_path / "reference.wav")
        await where.synthesize(Voice(work=1e6, cpu=True), text, "en", clip, params, conversion=how[n])
        return how[n].done

    return await asyncio.gather(one(0), one(1))


def keeps_sending(lane):
    """As in a work long enough for the voice to arrive."""
    lane.work_over = lambda: None


def converting(state):
    return lambda r: r["converting"] == state


def test_a_trained_voice_is_sent_once_and_the_blocks_come_converted(run, tmp_path):
    (tmp_path / "converts").write_text("ready", encoding="utf-8")

    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        assert (await ctx.until(connected))["converting"] == "ready"
        worker = Converter()
        keeps_sending(where.receivers[0])
        first = await two(where, tmp_path, "One.", worker)
        assert not first[0]
        await ctx.until(lambda _: where.receivers[0]._voices)
        assert await two(where, tmp_path, "Two.", worker) == [True, True]
        assert len(worker.exported) == 1
        assert not worker.exported[0].exists()
        assert any(told["receivers"] and told["receivers"][0]["converting"] == "sending" for told in ctx.told)

        rid = where.receivers[0].saved.id
        off = await receivers.receivers_set(ctx, {"id": rid, "trained_voices": False})
        assert [(r["trained_voices"], r["on"]) for r in off["receivers"]] == [(False, True)]
        assert await two(where, tmp_path, "Three.", worker) == [False, False]
        assert not receivers._read(tmp_path / "receivers.json")[0].trained_voices
        with pytest.raises(EngineError):
            await receivers.receivers_set(ctx, {"id": rid, "trained_voices": "no"})

    run(body)
    asked = [m for m in log(tmp_path) if "op" in m]
    assert [m["op"] for m in asked if m["op"] != "synth"] == ["voice", "forget", "quit"]
    converted = [m["convert"] for m in asked if m.get("text") == "Two."]
    assert converted == [{"voice": "hash of anna", "index_rate": 0.3, "pitch": -2}] * 2
    assert not any("convert" in m for m in asked if m.get("text") == "Three.")


@pytest.mark.parametrize("state", [None, "missing"])
def test_a_receiver_that_cannot_convert_gets_no_voice(run, tmp_path, state):
    if state:
        (tmp_path / "converts").write_text(state, encoding="utf-8")

    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        assert (await ctx.until(connected))["converting"] == (state or "old")
        assert await two(where, tmp_path, "One.", Converter()) == [False, False]

    run(body)
    assert {m["op"] for m in log(tmp_path) if "op" in m} == {"synth", "quit"}


@pytest.mark.parametrize("trouble", ["memory", "voice"])
def test_what_comes_back_unconverted_is_converted_here(run, tmp_path, trouble):
    (tmp_path / "converts").write_text("ready", encoding="utf-8")

    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        worker, lane = Converter(), where.receivers[0]
        keeps_sending(lane)
        await two(where, tmp_path, "One.", worker)
        await ctx.until(lambda _: lane._voices)
        assert await two(where, tmp_path, trouble, worker) == [False, False]
        if trouble == "memory":
            assert lane.converting() == "memory"
            assert await two(where, tmp_path, "Two.", worker) == [False, False]
        else:
            await ctx.until(lambda _: lane._voices)
            assert await two(where, tmp_path, "Two.", worker) == [True, True]
        assert not lane.resting()
        assert len(worker.exported) == (1 if trouble == "memory" else 2)

    run(body)


def test_a_voice_that_is_not_needed_any_more_is_not_sent_on(run, tmp_path):
    (tmp_path / "converts").write_text("ready", encoding="utf-8")
    (tmp_path / "hold").touch()

    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)
        worker = Converter()
        assert await two(where, tmp_path, "One.", worker) == [False, False]
        await ctx.until(converting("ready"))
        assert not worker.exported[0].exists()

    run(body)
    assert [m["op"] for m in log(tmp_path) if "op" in m][-2:] == ["cancel", "quit"]


def test_a_voice_is_sent_on_while_all_that_was_asked_for_waits_for_the_converter(run, tmp_path):
    (tmp_path / "converts").write_text("ready", encoding="utf-8")
    (tmp_path / "hold").touch()

    async def body(ctx, where):
        await receivers.receivers_add(ctx, {"address": LINE})
        await ctx.until(connected)

        def none_waits():
            return False

        where.behind.add(none_waits)
        await two(where, tmp_path, "One.", Converter())
        assert where.receivers[0]._sending
        where.behind.discard(none_waits)
        where.work_over()
        await ctx.until(converting("ready"))

    run(body)


def test_a_second_card_of_this_computer_always_gets_the_voices(tmp_path):
    lane = receivers.Receiver(receivers.Saved("1", "mimvox-card://1", trained_voices=False), tmp_path)
    assert lane.gets_voices()
    other = receivers.Receiver(receivers.Saved("1", LINE, trained_voices=False), tmp_path)
    assert not other.gets_voices()


def test_a_list_from_before_the_setting_sends_the_voices(tmp_path):
    kept = tmp_path / "receivers.json"
    kept.write_text(json.dumps({"receivers": [{"id": "a1", "address": LINE, "on": True}]}), encoding="utf-8")
    assert receivers._read(kept)[0].trained_voices
