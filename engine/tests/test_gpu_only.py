"""The cloud worker's MIMVOX_GPU_ONLY: a job that would go on on the processor fails, and nothing changes without it."""

import asyncio
import json
import os
import subprocess
import sys
import textwrap
import threading
from types import SimpleNamespace

import pytest
from mimvox_engine import book, gpu_fallback, llama, registry, rvc, speech, worker_kit, workerproc
from mimvox_engine.backends import clone, holos, omnivoice
from mimvox_engine.redub import handlers as redub
from mimvox_engine.registry import EngineError
from mimvox_engine.training import handlers as training_handlers
from mimvox_engine.workerproc import WorkerError
from test_cpu_speech import STUB_TORCH, _stub_worker
from test_training_resume import VENDORED, training  # noqa: F401
from test_translator import FakeServer, root, run  # noqa: F401

REFUSED = ("not_ready", "gpu_unavailable")
FULL = WorkerError("no_vram", "CUDA out of memory", reason="no_vram")
CUDA = {"device": {"backend": "cuda"}}


@pytest.fixture(params=[False, True], ids=["on a user's computer", "in the cloud"])
def gpu_only(request, monkeypatch):
    monkeypatch.delenv("MIMVOX_GPU_ONLY", raising=False)
    if request.param:
        monkeypatch.setenv("MIMVOX_GPU_ONLY", "1")
    return request.param


@pytest.fixture
def in_the_cloud(monkeypatch):
    monkeypatch.setenv("MIMVOX_GPU_ONLY", "1")


def refusal(call):
    with pytest.raises(EngineError) as info:
        call()
    assert not book._short_of_memory(info.value), "a book would wait for memory"
    return info.value.code, info.value.reason


@pytest.mark.parametrize(("value", "only"), [(None, False), ("", False), ("0", False), ("1", True)])
def test_only_the_variable_forbids_the_processor(monkeypatch, value, only):
    monkeypatch.delenv("MIMVOX_GPU_ONLY", raising=False)
    if value is not None:
        monkeypatch.setenv("MIMVOX_GPU_ONLY", value)
    assert worker_kit.gpu_only() is only


@pytest.mark.parametrize("want", ["cuda", "cpu"])
def test_a_worker_without_a_card(gpu_only, want):
    torch = SimpleNamespace(cuda=SimpleNamespace(is_available=lambda: False), backends=SimpleNamespace())
    if not gpu_only:
        assert worker_kit.pick_device(torch, want) == "cpu"
        return
    with pytest.raises(worker_kit.OpError) as info:
        worker_kit.pick_device(torch, want)
    assert (info.value.code, info.value.reason) == REFUSED


def test_a_worker_with_a_card_uses_it(gpu_only):
    assert worker_kit.pick_device(SimpleNamespace(cuda=SimpleNamespace(is_available=lambda: True)), "cuda") == "cuda"


def test_the_speech_model_does_not_load_beside_a_card_it_cannot_see(gpu_only, tmp_path):
    async def main():
        client, params = _stub_worker(tmp_path, "cuda")
        client.env["FAKE_CUDA"] = "0"
        try:
            return (await client.call("load", params, timeout=60.0, retry=False))["device"]
        except WorkerError as exc:
            return exc.code, exc.reason
        finally:
            await client.close()

    assert asyncio.run(main()) == (REFUSED if gpu_only else "cpu")


# The worker ends with os._exit once its input is closed; what it defined is then called here.
LOADED = """
import json, os, pathlib, runpy, sys, types
os._exit = lambda code: None
sys.path.insert(0, sys.argv[1])
worker = sys.argv[2]
sys.argv = sys.argv[2:]
names = runpy.run_path(worker)
g = (names.get("place") or names["op_load"]).__globals__
kit = g["kit"]
kit.gpu_fence = lambda *a, **k: None
FULL = "CUDA out of memory. Tried to allocate 2.00 GiB"
said = {}

def outcome(name, call):
    try:
        said[name] = call()
    except kit.OpError as exc:
        said[name] = [exc.code, exc.reason]
    except Exception as exc:
        said[name] = "no_vram" if kit.is_vram_error(exc) else repr(exc)

def on_the_card(device):
    if device == "cuda":
        raise sys.modules["torch"].OutOfMemoryError(FULL)
    return device
"""

SPEECH = """
import numpy as np
import torch
torch.OutOfMemoryError = type("OutOfMemoryError", (RuntimeError,), {})
g["WORKER"] = types.SimpleNamespace(check_cancel=lambda: None, progress=lambda data: None)
place, Slot = g["place"], g["Slot"]
outcome("full", lambda: place(on_the_card, True)[1])
outcome("not asked for", lambda: place(on_the_card, False)[1])
outcome("room", lambda: place(lambda device: None, True)[1])
torch.cuda.is_available = lambda: False
outcome("no card", lambda: place(on_the_card, True)[1])
del torch.cuda.is_available

folder = sys.argv[-1]
audio, stereo = folder + "/audio.npy", folder + "/stereo.npy"
np.save(audio, np.zeros(16000, dtype=np.float32))
np.save(stereo, np.zeros((2, 16000), dtype=np.float32))
sys.modules["whisper"] = types.SimpleNamespace(transcribe=lambda device, audio, **kw: on_the_card(device) and {})
g["ensure_asr"] = lambda name, allow: Slot(name, "cuda" if allow else "cpu", "cuda" if allow else "cpu", half=allow)
outcome("transcribe", lambda: g["op_transcribe"]({"audio": audio})["device"])

class Omni:
    def __init__(self, device):
        self.device = device

    def transcribe(self, *args):
        on_the_card(self.device)
        return []

def ensure_omniasr(allow):
    device = "cuda" if allow else "cpu"
    return Slot("omniasr", Omni(device), device)

g["ensure_omniasr"] = ensure_omniasr
outcome("omniasr", lambda: g["_transcribe_omniasr"](np.zeros(16000), "uk", True)["device"])

aux = types.SimpleNamespace(SAMPLE_RATE=16000)

def ensure(allow, mps=False, force_cpu=False):
    device = "cpu" if force_cpu else "cuda"
    return Slot("model", (device, device), device, aux=aux)

for name in ("ensure_sep", "ensure_tracks", "ensure_speakers"):
    g[name] = ensure
g["_separate"] = g["_split"] = lambda slot, *a: on_the_card(slot.device)
speakers = types.SimpleNamespace(
    SAMPLE_RATE=16000, MODEL_RATE=16000,
    find=lambda mono, aux, finder, check: on_the_card(finder), plan=lambda found: (0, None, []),
    split=lambda *a: None,
)
g["_load"] = lambda name: speakers
sys.modules["soxr"] = types.SimpleNamespace(resample=lambda x, a, b: x)
outs = {name: f"{folder}/{name}.npy" for name in ("speech", "music", "effects")}
outcome("vocals", lambda: g["op_separate_vocals"]({"audio": stereo, "out": folder + "/vocals.npy"})["device"])
outcome("tracks", lambda: g["op_separate_tracks"]({"audio": stereo, "out": outs})["device"])
outcome("speakers", lambda: g["op_separate_speakers"]({"audio": stereo, "out": folder})["device"])
pathlib.Path(os.environ["SAID"]).write_text(json.dumps(said))
"""

REFERENCE = """
import numpy as np
import torch
torch.OutOfMemoryError = type("OutOfMemoryError", (RuntimeError,), {})
g["_state"]["device"] = "cuda"
g["whisper_half"].load = lambda whisper, name, folder, device, half: on_the_card(device)
outcome("whisper", lambda: g["_with_whisper"](lambda model, fp16: model))
used = []

class Omni:
    def __init__(self, folder, device, half):
        on_the_card(device)
        used.append(device)

    def transcribe(self, *args):
        return []

g["omniasr"].Model = Omni
outcome("omniasr", lambda: g["_transcribe_omniasr"](np.zeros(16000, dtype=np.float32), 16000, "uk") and used[-1])
pathlib.Path(os.environ["SAID"]).write_text(json.dumps(said))
"""


def _said(tmp_path, body, worker, *args):
    stubs = tmp_path / "stubs"
    if not stubs.exists():
        (stubs / "torch").mkdir(parents=True)
        (stubs / "torch" / "__init__.py").write_text(STUB_TORCH, encoding="utf-8")
    argv = [sys.executable, "-c", LOADED + textwrap.dedent(body), str(stubs), str(worker), *map(str, args)]
    done = subprocess.run(
        argv,
        env=dict(os.environ, FAKE_CUDA="1", MIMVOX_OMNIVOICE_FAST="0", SAID=str(tmp_path / "said.json")),
        stdin=subprocess.DEVNULL,
        capture_output=True,
        text=True,
        encoding="utf-8",
        check=False,
        timeout=120,
    )
    assert done.returncode == 0, done.stderr
    return json.loads((tmp_path / "said.json").read_text())


def test_the_speech_worker_leaves_a_full_card_for_the_processor_only_on_a_users_computer(gpu_only, tmp_path):
    full = ["full", "transcribe", "omniasr", "vocals", "tracks", "speakers"]
    none = ["no card", "not asked for"]
    assert _said(tmp_path, SPEECH, speech.WORKER, "--models-root", tmp_path) == {
        "room": "cuda",
        **dict.fromkeys(none, list(REFUSED) if gpu_only else "cpu"),
        **{name: (["no_vram", "no_vram"] if name == "full" else "no_vram") if gpu_only else "cpu" for name in full},
    }


def test_a_reference_is_transcribed_on_the_processor_only_on_a_users_computer(gpu_only, tmp_path):
    _stub_worker(tmp_path, "cuda")  # writes the stub modules
    said = _said(tmp_path, REFERENCE, omnivoice.WORKER, "--model-dir", tmp_path, "--device", "cuda")
    assert said == dict.fromkeys(["whisper", "omniasr"], "no_vram" if gpu_only else "cpu")


class Client:
    """A model's worker on a full card; on the processor it works."""

    def __init__(self, device, error=FULL):
        self.device, self.error, self.stopped = device, error, False

    async def call(self, op, params=None, *args, **limits):
        if self.device == "cuda":
            raise self.error
        return {"op": op, "device": self.device}

    async def stop(self):
        self.stopped = True


def _model(monkeypatch, b, error=FULL):
    made = []
    for name, value in {"_client": None, "_cpu": False, "_runtime": CUDA, "_client_device": ""}.items():
        monkeypatch.setattr(b, name, value, raising=False)

    def ensure(*_runtime):
        if b._client is None:
            device = "cpu" if b._cpu else "cuda"
            b._client, b._client_device = Client(device, error), device
            made.append(b._client)
        return b._client

    monkeypatch.setattr(b, "_ensure_client", ensure)
    return made


@pytest.mark.parametrize("name", ["omnivoice", "voxcpm", "holos"])
def test_a_voice_model_that_a_full_card_has_no_room_for(gpu_only, monkeypatch, name):
    b = {"omnivoice": omnivoice.OmniVoiceBackend(), "voxcpm": clone.VOXCPM, "holos": holos.HolosBackend()}[name]
    made = _model(monkeypatch, b)

    def speak():
        return asyncio.run(b._call("synth", {}, timeout=1.0))

    if gpu_only:
        assert refusal(speak) == REFUSED
        assert [(c.device, c.stopped) for c in made] == [("cuda", True)]
    else:
        assert speak()["device"] == "cpu"
        assert [c.device for c in made] == ["cuda", "cpu"]


def test_omnivoice_that_did_not_fit_at_the_start_says_so_with_its_first_request(in_the_cloud, monkeypatch):
    b = omnivoice.OmniVoiceBackend()
    monkeypatch.setattr(omnivoice, "installed", lambda runtime: True)
    _model(monkeypatch, b, WorkerError(*REFUSED[:1], "no card", reason=REFUSED[1]))
    asyncio.run(b.load(CUDA))
    assert b.status() == "ready"
    assert refusal(lambda: asyncio.run(b._op("synth", {}))) == REFUSED
    assert refusal(lambda: asyncio.run(b.warm("reference.wav", reference_text="hello"))) == REFUSED


@pytest.mark.parametrize("error", [FULL, WorkerError(*REFUSED[:1], "no card", reason=REFUSED[1])])
def test_a_clip_that_cannot_be_transcribed_on_the_card(gpu_only, monkeypatch, error):
    b = omnivoice.OmniVoiceBackend()
    monkeypatch.setattr(omnivoice, "core_installed", lambda runtime: True)
    _model(monkeypatch, b, error)

    def inspect():
        return asyncio.run(b.inspect("reference.wav"))

    if gpu_only:
        assert refusal(inspect) == REFUSED
    else:
        assert inspect() is None


def _speech(error):
    worker = speech.SpeechWorker.__new__(speech.SpeechWorker)
    worker.allow_cuda, worker.client = True, Client("cuda", error)
    return worker


@pytest.mark.parametrize(("op", "refused"), [("transcribe", True), ("separate_vocals", True), ("denoise", False)])
def test_a_full_card_ends_speech_recognition_and_separation(gpu_only, op, refused):
    """The voice isolator has a small model for the processor (DPDFNet2) in its place."""
    with pytest.raises(speech.SpeechError) as info:
        asyncio.run(_speech(FULL).request(op, {}))
    if gpu_only and refused:
        assert refusal(lambda: (_ for _ in ()).throw(info.value.engine_error())) == REFUSED
    else:
        assert (info.value.code, info.value.engine_error().code) == ("no_vram", "no_memory")


def test_a_dub_does_not_go_on_without_a_separation_the_card_could_not_do(monkeypatch, tmp_path):
    error = ["not_ready"]

    async def separate(*args, **kwargs):
        raise speech.SpeechError(error[0], "no card", REFUSED[1])

    monkeypatch.setattr(redub.video, "installed", lambda data: True)
    monkeypatch.setattr(redub.video, "separate", separate)
    emit = SimpleNamespace(stage=lambda *a: None)

    def stems():
        return asyncio.run(redub._stems(None, None, tmp_path, emit, True))

    with pytest.raises(speech.SpeechError):
        stems()
    error[0] = "no_vram"
    assert stems()[0] is None


def test_a_translation_no_model_fits_the_card_for(gpu_only, root, monkeypatch):  # noqa: F811
    monkeypatch.setattr(FakeServer, "room", ())
    if gpu_only:
        assert refusal(lambda: run(root, ["Ja."])) == REFUSED
        assert refusal(lambda: run(root, ["Ja."], gpu=False)) == REFUSED
        assert all(on_the_card for _, on_the_card in FakeServer.started)
    else:
        assert run(root, ["Ja."])["device"] == "cpu"


# Python takes the arguments of llama-server: -m <the model's name> runs it as a module of the model's folder.
LLAMA = """import sys, time
card = sys.argv[sys.argv.index("--device") + 1] if "--device" in sys.argv else None
if card not in (None, "none", {there!r}):
    print(f'error while handling argument "--device": invalid device: {{card}}', *[""] * 20, sep="\\n", file=sys.stderr)
    sys.exit(1)
print("device", card, file=sys.stderr)
print("server is listening", file=sys.stderr, flush=True)
time.sleep(60)
"""


@pytest.mark.parametrize("there", ["CUDA0", "nothing"])
def test_a_language_model_names_the_card_it_needs(gpu_only, monkeypatch, tmp_path, there):
    monkeypatch.setattr(llama.sys, "platform", "linux" if sys.platform == "darwin" else sys.platform)
    (tmp_path / "llama_model.py").write_text(LLAMA.format(there=there), encoding="utf-8")
    server = llama.Server(sys.executable, tmp_path / "llama_model", 2048)

    async def start():
        try:
            await server.start()
            return server.tail[0]
        finally:
            await server.stop()

    if gpu_only and there == "nothing":
        assert refusal(lambda: asyncio.run(start())) == REFUSED
    else:
        assert asyncio.run(start()) == ("device CUDA0" if gpu_only else "device None")


RVC = """
import types, sys
class Config:
    device = {device!r}
class VoiceConverter:
    config = Config()
    cleanup_model = None
    def convert_audio(self, **kw):
        open(kw["audio_output_path"], "w").close()
"""


@pytest.mark.parametrize("device", ["cpu", "cuda:0"])
def test_a_trained_voice_is_not_applied_on_the_processor(gpu_only, tmp_path, device):
    applio = tmp_path / "applio"
    (applio / "rvc" / "infer").mkdir(parents=True)
    (applio / "rvc" / "infer" / "infer.py").write_text(RVC.format(device=device), encoding="utf-8")
    (applio / "torch.py").write_text("", encoding="utf-8")
    (applio / "faiss.py").write_text("read_index = None\n", encoding="utf-8")
    ask = {"id": 1, "op": "convert", "in": "in.wav", "out": str(tmp_path / "out.wav"), "pth": "m.pth"}
    argv = [sys.executable, "-I", rvc.WORKER, "--applio", applio]
    log = tmp_path / "stderr.txt"
    with log.open("wb") as stderr:
        worker = subprocess.Popen(argv, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, encoding="utf-8")
    limit = threading.Timer(60, worker.kill)
    limit.start()
    with worker:
        worker.stdin.write(json.dumps(ask) + "\n")
        worker.stdin.flush()
        # The input stays open until then: the worker ends with it, also before it has answered.
        answer = next((a for a in map(json.loads, worker.stdout) if a.get("id") == 1), None)
    limit.cancel()
    assert answer, log.read_text(encoding="utf-8")
    if gpu_only and device == "cpu":
        assert (answer["code"], answer["reason"]) == REFUSED
    else:
        assert answer["ok"], log.read_text(encoding="utf-8")


class Probed:
    def __init__(self, device):
        self.device, self.calls, self.env = device, [], {}

    async def call(self, op, params=None, **limits):
        self.calls.append(op)
        return {"device": self.device, "problem": None}

    async def stop(self):
        self.calls.append("stop")


@pytest.mark.parametrize("device", ["cpu", "cuda:0"])
def test_a_training_asks_first_which_device_applio_finds(gpu_only, monkeypatch, device):
    gpu_fallback.configure(CUDA, None)
    worker = rvc.RvcWorker.__new__(rvc.RvcWorker)
    worker.client, worker.loaded_model, worker.checked = Probed(device), None, False
    monkeypatch.setattr(rvc, "get", lambda runtime: worker)

    def check():
        asyncio.run(rvc.check_device(CUDA))

    if gpu_only and device == "cpu":
        assert refusal(check) == REFUSED
    else:
        check()
    assert worker.client.calls == (["probe", "stop"] if gpu_only else [])


SAYS = """
if args[0] == {step!r}:
    print({said!r}, flush=True)
    if {stays!r}:
        import time
        time.sleep(60)
"""
APPLIO_SAYS = ("train.py", "extract/extract.py")
PITCH = "[!] GPU pitch extraction failed for /logs/{voice}/0.wav on cuda:0 ({error}). Falling back to CPU..."
SHORT = "Padding size should be less than the corresponding input dimension, but got: padding (512, 512) at dimension 2"
TWO_DEVICES = "Expected all tensors to be on the same device, but found at least two devices, cuda:0 and cpu!"
ASYNC = "\nCUDA kernel errors might be asynchronously reported at some other API call.\n"


@pytest.mark.parametrize(
    ("step", "said", "left"),
    [
        ("extract", PITCH.format(voice="mimvox_a", error="CUDA error: unspecified launch failure" + ASYNC), True),
        ("extract", PITCH.format(voice="mimvox_a", error="CUDA out of memory. Tried to allocate 20.00 MiB"), True),
        ("extract", PITCH.format(voice="mimvox_a", error="cuDNN error: CUDNN_STATUS_EXECUTION_FAILED"), True),
        ("extract", PITCH.format(voice="mimvox_a", error="cuFFT error: CUFFT_INTERNAL_ERROR"), True),
        ("extract", "Starting pitch extraction on cpu using rmvpe...", True),
        ("train", "Training with CPU, this will take a long time.", True),
        ("extract", PITCH.format(voice="mimvox_a", error=SHORT), False),
        ("extract", PITCH.format(voice="mimvox_CUDA", error=SHORT), False),
        ("extract", PITCH.format(voice="mimvox_a", error=TWO_DEVICES), False),
        ("extract", "Starting pitch extraction on cuda:0 using rmvpe...", False),
    ],
)
def test_a_training_that_applio_moves_to_the_processor(gpu_only, training, monkeypatch, step, said, left):  # noqa: F811
    asked = []

    async def check_device(runtime):
        asked.append(runtime)

    monkeypatch.setattr(training_handlers.rvc, "check_device", check_device)
    core = training.applio / "core.py"
    says = SAYS.format(step=step, said=said, stays=gpu_only and left)
    core.write_text(core.read_text(encoding="utf-8") + says, encoding="utf-8")
    steps = ["preprocess", "extract", "train", "index"]
    if gpu_only and left:
        assert refusal(training.train) == REFUSED
        steps = steps[: steps.index(step) + 1]
    else:
        training.train()
    assert [step for step, _ in training.seen()] == steps
    assert len(asked) == gpu_only


def test_applio_still_says_what_the_training_listens_for():
    text = "".join((VENDORED / "rvc" / "train" / name).read_text(encoding="utf-8") for name in APPLIO_SAYS)
    for said in ("GPU pitch extraction failed for {inp_path} on {self.device} ({gpu_err})", "Training with CPU"):
        assert said in text
    assert 'devices_str = ", ".join(devices)\n    print(f"Starting pitch extraction on {devices_str}' in text


def test_no_part_of_the_engine_moves_to_the_processor(gpu_only):
    gpu_fallback.configure({"device": {"backend": "xpu"}}, None)
    try:
        if gpu_only:
            assert refusal(lambda: gpu_fallback.fall_back(gpu_fallback.SPEECH, "lost")) == REFUSED
        else:
            gpu_fallback.fall_back(gpu_fallback.SPEECH, "lost")
        assert gpu_fallback.on_cpu(gpu_fallback.SPEECH) is not gpu_only
    finally:
        gpu_fallback.configure({}, None)


def test_the_jobs_error_names_the_card_through_an_error_that_does_not():
    worker = WorkerError(REFUSED[0], "no card", reason=REFUSED[1])
    try:
        raise rvc.RvcError("failed") from worker
    except rvc.RvcError as exc:
        error = registry.failure(exc, "Failed.")
    assert (error["code"], error["reason"]) == REFUSED
    assert error["message"] == workerproc.worker_sentence(REFUSED[1]) == speech.t("worker.gpu_unavailable")
