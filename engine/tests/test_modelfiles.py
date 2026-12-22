"""Setup's models are found in the data folder, then in the runtime of runtime.toml, where nothing is ever written."""

import asyncio
import json
import os
import subprocess
import sys
from pathlib import Path

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import (
    book,
    cast,
    components,
    config,
    denoise,
    llama,
    modelfiles,
    omniasr,
    speech,
    translator,
    worker_kit,
)
from mimvox_engine.redub import handlers
from mimvox_engine.registry import EngineError
from mimvox_engine.workerproc import WorkerClient, WorkerError, worker_sentence
from test_cpu_speech import LAUNCH, STUB_TORCH, STUB_WHISPER, _stub_worker

HYMT = "hy-mt3-1.8b"
MODELS = {
    "whisper": speech.asr_path,
    "roformer": speech.separator_path,
    "omniasr": speech.omniasr_path,
    "isolator": speech.denoiser_path,
    "dpdfnet": denoise.model_path,
    "hy-mt3": lambda root: translator.model_path(root, HYMT),
    "gemma": cast.model_path,
    "llama": llama.server_path,
}
OPTIONAL = ("isolator", "dpdfnet")  # None when they are nowhere


def file_of(name):
    server = "llama-server.exe" if sys.platform == "win32" else "llama-server"
    return {
        "whisper": "models/whisper/large-v3-turbo.pt",
        "roformer": "models/mel-band-roformer/MelBandRoformer.ckpt",
        "omniasr": "models/omniasr/model.safetensors",
        "isolator": "models/voice-isolator/denoiser.safetensors",
        "dpdfnet": "models/dpdfnet/dpdfnet2_48khz_hr.onnx",
        "hy-mt3": "models/hy-mt3/Hy-MT3-1.8B-Q4_K_M.gguf",
        "gemma": "models/llm/gemma-4-12b-it-Q4_K_M.gguf",
        "llama": f"llama/{server}",
    }[name]


def put(root, name):
    path = root / file_of(name)
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(b"model")
    return path


@pytest.fixture
def data(tmp_path):
    (tmp_path / "data").mkdir()
    return tmp_path / "data"


@pytest.fixture
def volume(tmp_path, monkeypatch):
    root = tmp_path / "volume" / "runtime"
    root.mkdir(parents=True)
    monkeypatch.setattr(components, "_off", set())
    monkeypatch.delenv("MIMVOX_NO_DOWNLOADS", raising=False)
    modelfiles.configure({"paths": {"root": str(root)}})
    yield root
    modelfiles.configure({})


@pytest.mark.parametrize("name", MODELS)
def test_a_model_only_under_the_runtime_folder_is_found(data, volume, name):
    path = put(volume, name)
    assert MODELS[name](data) == path
    assert list(data.iterdir()) == []


def test_studio_is_ready_with_its_models_in_either_folder(data, volume):
    models = [speech.TRACKS_FILE, *speech.SPEAKERS_FILES]
    for root, model in zip([volume, data / "runtime", volume], models, strict=True):
        assert not speech.tracks_ready(data)
        path = root / "models" / model
        path.parent.mkdir(parents=True)
        path.write_bytes(b"model")
    assert speech.tracks_ready(data)


# The worker ends with os._exit once its input is closed.
PATHS = """import json, os, pathlib, runpy, sys
os._exit = lambda code: None
found, worker = sys.argv[1:3]
del sys.argv[1:3]
names = runpy.run_path(worker)
pathlib.Path(found).write_text(json.dumps({k: str(v) for k, v in names.items() if k.endswith(("_PATH", "_DIR"))}))
"""


def test_the_speech_worker_finds_every_model_under_the_runtime_folder(tmp_path, data, volume):
    files = {
        "WHISPER_DIR": speech.ASR_FILE,
        "OMNIASR_DIR": Path(omniasr.DIR) / "model.safetensors",
        "SEP_PATH": speech.SEPARATOR_FILE,
        "TRACKS_PATH": speech.TRACKS_FILE,
        "DIARIZE_DIR": speech.SPEAKERS_FILES[0],
        "MOSS_PATH": speech.SPEAKERS_FILES[1],
        "DENOISE_PATH": speech.DENOISE_FILE,
    }
    expected = {}
    for name, file in files.items():
        path = volume / "models" / file
        path.parent.mkdir(parents=True)
        path.write_bytes(b"model")
        expected[name] = str(path.parent if name.endswith("_DIR") else path)
    found = tmp_path / "found.json"
    roots = [data / "runtime" / "models", volume / "models"]
    argv = [sys.executable, "-c", PATHS, found, speech.WORKER, "--models-root", *roots]
    subprocess.run(argv, check=True, stdin=subprocess.DEVNULL, timeout=60)
    assert json.loads(found.read_text()) == expected


@pytest.mark.parametrize("name", MODELS)
def test_the_data_folder_comes_first(data, volume, name):
    put(volume, name)
    path = put(data / "runtime", name)
    assert MODELS[name](data) == path


@pytest.mark.parametrize("name", MODELS)
def test_a_model_in_neither_belongs_in_the_data_folder(data, volume, name):
    expected = None if name in OPTIONAL else data / "runtime" / file_of(name)
    assert MODELS[name](data) == expected


def test_without_a_runtime_folder_only_the_data_folder_is_looked_at(data):
    modelfiles.configure({})
    assert modelfiles.folders(data) == [data / "runtime"]


def test_a_runtime_in_the_data_folder_is_looked_at_once(data):
    try:
        modelfiles.configure({"paths": {"root": str(data / "runtime")}})
        assert modelfiles.folders(data) == [data / "runtime"]
    finally:
        modelfiles.configure({})


def test_casting_and_translation_are_installed_from_the_runtime_folder(data, volume):
    assert not cast.installed(data)
    assert translator.installed(data) == []
    for name in ("llama", "gemma", "hy-mt3"):
        put(volume, name)
    assert cast.installed(data)
    assert translator.installed(data) == [HYMT]


def test_the_speech_worker_is_given_both_folders(data, volume, monkeypatch):
    monkeypatch.setattr(speech, "_WORKER", None)
    argv = [str(part) for part in speech.get({}, data).client.argv]
    assert argv[argv.index("--models-root") + 1 :] == [str(data / "runtime" / "models"), str(volume / "models")]


WHISPER_ON_DISK = """
import pathlib

_MODELS = {"turbo": "https://nowhere.invalid/hash/large-v3-turbo.pt"}

def note(line):
    with open(os.environ["FAKE_WHISPER"], "a") as fh:
        fh.write(line + "\\n")

def _download(url, root, in_memory):
    path = pathlib.Path(root, url.rpartition("/")[2])
    note(f"library {path}")
    path.write_bytes(b"downloaded")
    return str(path)

def load_model(name, device, download_root):
    note(f"loaded {_download(_MODELS[name], download_root, False)}")
"""


def load_whisper(tmp_path, *roots, gpu=False, **env):
    """What the real speech worker does with Whisper over stub libraries: the lines of ``WHISPER_ON_DISK``."""
    stubs, notes = tmp_path / "stubs", tmp_path / "whisper"
    (stubs / "whisper").mkdir(parents=True)
    (stubs / "torch.py").write_text(STUB_TORCH, encoding="utf-8")
    (stubs / "whisper" / "__init__.py").write_text(
        STUB_WHISPER + WHISPER_ON_DISK + "\nfrom . import transcribe\n", encoding="utf-8"
    )
    (stubs / "whisper" / "transcribe.py").write_text("", encoding="utf-8")
    notes.write_text("")
    argv = [sys.executable, "-c", LAUNCH, str(stubs), speech.WORKER, "--models-root", *roots]
    env = dict(os.environ, FAKE_CUDA="1" if gpu else "0", FAKE_WHISPER=str(notes), **env)

    async def main():
        client = WorkerClient("speech", argv, env, start_timeout=60.0)
        try:
            await client.call("load_asr", {"allow_cuda": gpu}, timeout=60.0, retry=False)
        finally:
            await client.close()

    try:
        asyncio.run(main())
        error = None
    except WorkerError as exc:
        error = exc
    return notes.read_text().splitlines(), error


def test_whisper_under_the_runtime_folder_is_loaded_as_it_is(tmp_path, data, volume):
    path = put(volume, "whisper")
    lines, error = load_whisper(tmp_path, data / "runtime" / "models", volume / "models")
    assert (lines, error) == ([f"loaded {path}"], None)
    assert path.read_bytes() == b"model"
    assert list(data.iterdir()) == []


def test_whisper_in_neither_is_downloaded_into_the_data_folder(tmp_path, data, volume):
    path = data / "runtime" / file_of("whisper")
    lines, error = load_whisper(tmp_path, data / "runtime" / "models", volume / "models")
    assert (lines, error) == ([f"library {path}", f"loaded {path}"], None)
    assert list(volume.iterdir()) == []


@pytest.mark.parametrize("gpu", [False, True])
def test_whisper_in_neither_is_an_error_where_nothing_may_be_downloaded(tmp_path, data, volume, gpu):
    roots = (data / "runtime" / "models", volume / "models")
    lines, error = load_whisper(tmp_path, *roots, gpu=gpu, MIMVOX_NO_DOWNLOADS="1")
    assert lines == []
    assert (error.code, error.reason) == ("model_missing", "whisper_missing")
    assert [*data.iterdir(), *volume.iterdir()] == []


@pytest.mark.parametrize(
    "missing", ["whisper_missing", "music_removal_missing", "tracks_missing", "noise_removal_missing"]
)
def test_the_speech_workers_reason_for_a_missing_model_is_passed_on(monkeypatch, missing):
    worker = speech.SpeechWorker([Path("models")], allow_cuda=False)

    async def refuse(*_args, **_kw):
        raise WorkerError("model_missing", "It is not installed.", reason=missing)

    monkeypatch.setattr(worker.client, "call", refuse)
    with pytest.raises(speech.SpeechError) as info:
        asyncio.run(worker.prepare())
    error = info.value.engine_error()
    assert (error.code, error.reason) == ("not_ready", missing)


def test_a_book_and_a_search_without_the_casting_model_say_so(ctx):
    params = {"chapters": [{"title": "One", "text": "“Hello,” said Ruth."}], "language": "en"}
    start = {**params, "voice_id": "own", "voices": {"men": "m"}}
    for asked in (book.book_start(ctx, start), book.book_cast(ctx, params)):
        with pytest.raises(EngineError) as info:
            asyncio.run(asked)
        assert (info.value.code, info.value.reason) == ("not_ready", "cast_missing")


def test_a_dub_without_the_translation_model_says_so(data, volume, monkeypatch):
    monkeypatch.setattr(handlers, "_models_not_loading", lambda: None)
    monkeypatch.setattr(handlers.importlib.util, "find_spec", lambda name: object())
    with pytest.raises(EngineError) as info:
        handlers._check_speech_ready(config.DataDir(data), translate=True)
    assert (info.value.code, info.value.reason) == ("not_ready", "translation_missing")


SERVE = """
import asyncio, pathlib, sys
from mimvox_engine import server
asyncio.run(server.serve(sys.argv[1], pathlib.Path(sys.argv[2]), sys.stdout.buffer, sys.stdin.buffer))
"""


def test_a_started_engine_finds_the_models_of_its_runtime(tmp_path, data):
    volume = tmp_path / "volume" / "runtime"
    for name in ("llama", "gemma", "hy-mt3", "roformer"):
        put(volume, name)
    toml = volume.parent / "runtime.toml"
    toml.write_text(f"[paths]\nroot = '{volume}'\n\n[device]\nbackend = 'cpu'\n", encoding="utf-8")
    engine = subprocess.run(
        [sys.executable, "-c", SERVE, str(toml), str(data)],
        input=b'{"id": 1, "method": "shutdown", "params": {}}\n',
        env=dict(os.environ, PYTHONPATH=str(Path(speech.__file__).parents[1])),
        capture_output=True,
        check=False,
        timeout=120,
    )
    lines = [json.loads(line) for line in engine.stdout.splitlines()]
    hello = next((line["data"] for line in lines if line.get("event") == "ready"), None)
    assert hello is not None, engine.stderr.decode(errors="replace")
    assert {"cast", "translation", "music_removal"} <= set(hello["components"])


def test_the_missing_model_is_named_in_the_users_language():
    assert worker_sentence("whisper_missing").startswith("Speech recognition is missing.")


@pytest.mark.parametrize("device", ["cpu", "cuda"])
def test_a_reference_is_not_transcribed_by_a_whisper_that_would_be_downloaded(tmp_path, monkeypatch, device):
    monkeypatch.setenv("MIMVOX_NO_DOWNLOADS", "1")

    async def main():
        client, params = _stub_worker(tmp_path, device)
        (tmp_path / "no-whisper").mkdir()
        client.argv += ["--whisper-dir", str(tmp_path / "no-whisper")]
        sf.write(params["ref"], np.zeros(16000, dtype=np.float32), 16000)
        try:
            await client.call("inspect", {"ref": params["ref"], "detect": False}, timeout=60.0, retry=False)
        finally:
            await client.close()

    with pytest.raises(WorkerError) as info:
        asyncio.run(main())
    assert (info.value.code, info.value.reason) == ("model_missing", "whisper_missing")


@pytest.mark.parametrize(("value", "forbidden"), [(None, False), ("", False), ("0", False), ("1", True)])
def test_downloads_are_forbidden_only_by_the_variable(monkeypatch, value, forbidden):
    monkeypatch.delenv("MIMVOX_NO_DOWNLOADS", raising=False)
    if value is not None:
        monkeypatch.setenv("MIMVOX_NO_DOWNLOADS", value)
    assert worker_kit.no_downloads() is forbidden


def test_a_dub_without_whisper_is_refused_before_it_starts_where_nothing_may_be_downloaded(data, volume, monkeypatch):
    monkeypatch.setattr(handlers, "_models_not_loading", lambda: None)
    monkeypatch.setattr(handlers.importlib.util, "find_spec", lambda name: object())
    handlers._check_speech_ready(config.DataDir(data), translate=False)
    monkeypatch.setenv("MIMVOX_NO_DOWNLOADS", "1")
    with pytest.raises(EngineError) as info:
        handlers._check_speech_ready(config.DataDir(data), translate=False)
    assert (info.value.code, info.value.reason) == ("not_ready", "whisper_missing")
    put(volume, "whisper")
    handlers._check_speech_ready(config.DataDir(data), translate=False)
