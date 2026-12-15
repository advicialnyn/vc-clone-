"""ZONOS3-Mini worker (weights Apache-2.0, code MIT, Zyphra): 43 languages, 44.1 kHz. It copies a voice from a speaker
embedding, so it needs no transcript of the recording.

    python -I zonos_worker.py --model-dir <data>/runtime/models/zonos [--device cuda|xpu|cpu|mps]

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

CODES = {"en": "en_us", "fr": "fr_fr", "pt": "pt_br", "zh": "cmn"}
FRAMES_PER_S = 15
# The rows of zonos_styles.npy: Zyphra's published directions, each at the strength its own studio uses.
STYLES = ("whisper", "shout", "sad", "happy", "angry")
_voice = {"key": None, "embedding": None}
_state = {"decoder": None, "styles": None}


def load(model_dir, device):
    import numpy as np
    import torch
    from transformers import AutoModel

    dtype = torch.float32 if device == "cpu" else torch.bfloat16
    model = AutoModel.from_pretrained(model_dir, trust_remote_code=True, local_files_only=True, dtype=dtype).eval()
    # The codec and the speaker encoder use complex numbers, which Metal and Intel cards only partly support; on the
    # processor they take 0.06 s per second of speech.
    (model if device == "cuda" else model.lm).to(device)
    fast = common.load_by_path("mimvox_zonos_fast", HERE / "zonos_fast.py")
    _state["decoder"] = fast.speed_up(model)
    _state["styles"] = torch.from_numpy(np.load(HERE / "zonos_styles.npy").astype("float32"))
    _voice["key"] = None
    return model


def _embedding(model, wav, key):
    if _voice["key"] != key:
        import soundfile as sf

        x, sr = sf.read(wav, dtype="float32", always_2d=True)
        _voice["key"], _voice["embedding"] = key, model.embed_speaker(x.T, sr)
    return _voice["embedding"]


def _until_pause(x, sr, text):
    """``x`` up to the first pause after all of ``text`` had time to be said."""
    import numpy as np

    step = sr // 100
    whole = len(x) // step * step
    if not whole:
        return x
    loud = np.sqrt((x[:whole].reshape(-1, step) ** 2).mean(axis=1))
    need, spoken, quiet = 5 * sum(map(str.isalnum, text)), 0, 0
    for i, on in enumerate(loud > 0.06 * loud.max()):
        spoken, quiet = spoken + on, 0 if on else quiet + 1
        if quiet >= 12 and spoken >= need:
            return x[: (i - 4) * step]
    return x


def speak(model, text, lang, prompt, req):
    key = (req["ref"], req.get("start"), req.get("end"), Path(req["ref"]).stat().st_mtime_ns)
    direction = _state["decoder"].style
    direction.zero_()
    if req.get("style") in STYLES:
        direction.copy_(_state["styles"][STYLES.index(req["style"])])

    def take():
        return model.generate(
            text,
            language=CODES.get(lang, lang),
            speaker_embedding=_embedding(model, prompt["wav"], key),
            temperature=max(0.4, min(1.1, 0.75 * float(req.get("expressiveness") or 0.8) / 0.8)),
            max_new_frames=int(FRAMES_PER_S * (2.5 + 0.2 * len(text))),
            text_normalization=False,
        ).waveform.numpy()

    sr = model.config.sampling_rate
    if not common.is_short(text, lang, words=5):
        return take(), sr
    # The model learned from sentences: after a few words it may pause, then repeat them or babble. From the shipped
    # American clips Whisper heard 65 % of such takes right, and 94 % of the middle ones of three cut at that pause.
    return sorted((_until_pause(take(), sr, text) for _ in range(3)), key=len)[1], sr


common.run("zonos", INP, OUT, args, load, speak, release=lambda: _state.update(decoder=None, styles=None))
os._exit(0)
