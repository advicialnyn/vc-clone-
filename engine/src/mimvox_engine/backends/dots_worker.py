"""dots.tts worker (Apache-2.0, Dots Studio): its one-round model, 48 kHz.

    python -I dots_worker.py --model-dir <data>/runtime/models/dots [--device cuda|xpu|cpu|mps]

Ops: see ``clone_worker.py``.
"""

import importlib.util
import os
from pathlib import Path

HERE = Path(__file__).absolute().parent
_spec = importlib.util.spec_from_file_location("mimvox_clone_worker", HERE / "clone_worker.py")
common = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(common)
INP, OUT = common.kit.open_channels()  # before torch: it prints, also from C code
args = common.parse_args()

# dots_tts.data.pipelines.tts_pipeline.DEFAULT_TRAIN_TEMPLATE, up to the sound.
TEXT, SOUND = "[文本]", "[文本对应语音]"
PATCHES_PER_S = 6.25
NO_SPACES = {"ja", "km", "lo", "my", "th", "yue", "zh"}
_voice = {"key": None, "value": None}
_state = {"decoder": None}


def _open(model_dir, device):
    """The library's model in half precision, read from the file straight onto ``device``. The library fills its layers
    with random numbers in RAM first: 9 GB for a 4.4 GB file, and over a minute."""
    import torch
    from dots_tts.models.dots_tts import model

    parts = model.DotsTtsCore

    def build(*a, **kw):
        with torch.device("meta"):
            core = parts(*a, **kw)
        return core.to(torch.bfloat16).to_empty(device=device)

    model.DotsTtsCore = build
    try:
        return model.DotsTtsModel.from_pretrained(model_dir)
    finally:
        model.DotsTtsCore = parts


def load(model_dir, device):
    from loguru import logger

    logger.remove()
    model = _open(model_dir, device)
    fast = common.load_by_path("mimvox_dots_fast", HERE / "dots_fast.py")
    if device == "cpu":
        fast.shrink(model)
    model.vocoder.to(device)
    _state["decoder"] = fast.Decoder(model)
    _voice["key"] = None
    return model


def _read(model, wav):
    import soundfile as sf
    import torch
    from dots_tts.utils.audio import high_quality_resample

    x, sr = sf.read(wav, dtype="float32", always_2d=True)
    return high_quality_resample(torch.from_numpy(x.mean(axis=1))[None], sr, model.config.vocoder.sample_rate)


def speak(model, text, lang, prompt, req):
    import torch

    if not prompt["text"]:
        raise common.kit.OpError("bad_request", "No words were heard in the recording of this voice.")
    decoder = _state["decoder"]
    key = (req["ref"], req.get("start"), req.get("end"), Path(req["ref"]).stat().st_mtime_ns)
    if _voice["key"] != key:
        _voice["key"], _voice["value"] = key, decoder.voice(_read(model, prompt["wav"]))
    said = f"[{lang.upper()}]{prompt['text'].strip()}\n{text}"
    parts = (TEXT, said, SOUND)
    ids = [i for part in parts for i in model.tokenizer.encode(part, add_special_tokens=False)]
    ids.append(model.audio_gen_start_id)
    most = int(PATCHES_PER_S * (2.5 + 0.2 * len(text)))
    ids = torch.tensor(ids, device=decoder.device)
    # On a word or two it sometimes adds a sound: Whisper heard 83 % of such takes right, 91 % of the shortest of three.
    few = len(text) <= 8 if lang in NO_SPACES else len(text.split()) <= 2
    takes = [decoder.speak(ids, _voice["value"], most) for _ in range(3 if few else 1)]
    return min(takes, key=len).numpy(), model.config.vocoder.sample_rate


common.run("dots", INP, OUT, args, load, speak, release=lambda: (_state.update(decoder=None), _voice.update(key=None)))
os._exit(0)
