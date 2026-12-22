"""Setup's models are found in the data folder, then in the runtime of runtime.toml, where nothing is ever written."""

import asyncio
import os
import sys

import numpy as np
import pytest
import soundfile as sf
from mimvox_engine import cast, components, denoise, llama, modelfiles, speech, translator, worker_kit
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
    assert speech.SpeechError(error.code, error.message).engine_error().code == "not_ready"
    assert [*data.iterdir(), *volume.iterdir()] == []


def test_the_missing_model_is_named_in_the_users_language():
    assert worker_sentence("whisper_missing").startswith("Speech recognition is missing.")


@pytest.mark.parametrize("device", ["cpu", "cuda"])
def test_a_reference_is_not_transcribed_by_a_whisper_that_would_be_downloaded(tmp_path, monkeypatch, device):
    monkeypatch.setenv("MIMVOX_NO_DOWNLOADS", "1")

    async def main():
        client, params = _stub_worker(tmp_path, device)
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
    from mimvox_engine import config

    monkeypatch.setattr(handlers, "_models_not_loading", lambda: None)
    monkeypatch.setattr(handlers.importlib.util, "find_spec", lambda name: object())
    handlers._check_speech_ready(config.DataDir(data), translate=False)
    monkeypatch.setenv("MIMVOX_NO_DOWNLOADS", "1")
    with pytest.raises(EngineError) as info:
        handlers._check_speech_ready(config.DataDir(data), translate=False)
    assert info.value.code == "not_ready"
    put(volume, "whisper")
    handlers._check_speech_ready(config.DataDir(data), translate=False)
