"""Zero-shot voice-conversion worker on Seed-VC (GPL-3.0). Standalone: it imports nothing from ``mimvox_engine`` and
loads ``worker_kit.py`` by its file path."""

import argparse
import collections
import gc
import importlib.util
import os
import sys
import time
import types
from pathlib import Path


def _load_kit():
    path = Path(__file__).absolute().parent / "worker_kit.py"
    spec = importlib.util.spec_from_file_location("mimvox_worker_kit", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


# Hosted: the OmniVoice worker loads this file into its own process (about 1.5 GB of commit and 1 GB of RAM less) and
# first sets ``__hosted__`` = {"kit", "worker", "argv"}; it then serves ``OPS`` itself.
HOST = globals().get("__hosted__")
kit = HOST["kit"] if HOST else _load_kit()
if not HOST:
    INP, OUT = kit.open_channels()

ap = argparse.ArgumentParser()
ap.add_argument("--seed-vc", required=True)
ap.add_argument("--models", required=True)
ap.add_argument("--device", default="cuda")
ap.add_argument(
    "--unload-after", type=float, default=float(os.environ.get("MIMVOX_ZSVC_UNLOAD_S", "0"))
)  # 0: exit instead
args = ap.parse_args(HOST["argv"] if HOST else None)

SEED_VC = Path(args.seed_vc).absolute()
MODELS = Path(args.models).absolute()
SR = 22050  # the speech model's rate (mel hop 256)
HOP = 256
REF_MAX_S = 20.0  # reference used (Seed-VC allows 25 s, but prompt + source share a 30 s context)
CONTEXT_FRAMES = SR // HOP * 30
OVERLAP_FRAMES = 16  # crossfade between windows of a long source
STEPS = 12  # 12 to 25 gave the same speaker similarity and WER, at half the time
WARM_STEPS = 4  # the warm-up conversion (its output is thrown away)
CFG = 0.7  # inference_cfg_rate (upstream default)
PROMPT_CACHE = 2

sys.path.insert(0, str(SEED_VC))


def _stub_unused_imports():
    """Seed-VC imports descript-audio-codec and matplotlib for code the speech model never runs: stand-ins keep them
    out of the engine venv."""
    if importlib.util.find_spec("dac") is None:
        dac, nn_, quant = (types.ModuleType(n) for n in ("dac", "dac.nn", "dac.nn.quantize"))

        class VectorQuantize:
            def __init__(self, *_a, **_k):
                raise RuntimeError("vector quantization is not available")

        quant.VectorQuantize = VectorQuantize
        dac.nn, nn_.quantize = nn_, quant
        sys.modules.update({"dac": dac, "dac.nn": nn_, "dac.nn.quantize": quant})
    if importlib.util.find_spec("matplotlib") is None:
        mpl, pylab = types.ModuleType("matplotlib"), types.ModuleType("matplotlib.pylab")
        mpl.use = lambda *_a, **_k: None
        mpl.pylab = pylab
        sys.modules.update({"matplotlib": mpl, "matplotlib.pylab": pylab})


_stub_unused_imports()

import numpy as np  # noqa: E402
import soundfile as sf  # noqa: E402
import torch  # noqa: E402
import torchaudio  # noqa: E402

_state = {"model": None, "ran": False}  # ran: one conversion has run since the models were loaded
_prompts = collections.OrderedDict()  # (path, mtime, size) -> (prompt_condition, mel2, style, loudness)


def _device():
    return torch.device(kit.pick_device(torch, args.device))


def _vram_gb():
    api = kit.accel(torch)
    return round(api.memory_reserved() / 2**30, 2) if api is not None else 0.0


def _need(*parts):
    path = MODELS.joinpath(*parts)
    if not path.is_file():
        print(f"[zsvc] {path} is missing", file=sys.stderr, flush=True)
        raise kit.OpError(
            "model_missing",
            "Native accent is missing a file. Install it again in Settings > Modules.",
            reason="native_accent_missing",
        )
    return path


def op_load(_req=None):
    if _state["model"] is not None:
        return {"load_s": 0.0, "device": str(_state["model"]["device"]), "vram_gb": _vram_gb()}
    t0 = time.time()
    import yaml
    from modules.audio import mel_spectrogram
    from modules.bigvgan import bigvgan
    from modules.campplus.DTDNN import CAMPPlus
    from modules.commons import build_model, load_checkpoint, recursive_munch
    from transformers import AutoFeatureExtractor, WhisperModel

    dev = _device()
    half = dev.type in kit.GPUS
    if half:
        kit.gpu_fence(start=True)
    with _need("dit", "config_dit_mel_seed_uvit_whisper_small_wavenet.yml").open(encoding="utf-8") as fh:
        config = yaml.safe_load(fh)
    mp = recursive_munch(config["model_params"])
    mp.dit_type = "DiT"
    dit = build_model(mp, stage="DiT")
    dit, *_ = load_checkpoint(
        dit,
        None,
        _need("dit", "DiT_seed_v2_uvit_whisper_small_wavenet_bigvgan_pruned.pth"),
        load_only_params=True,
        ignore_modules=[],
        is_distributed=False,
    )
    for k in dit:
        dit[k].eval().to(dev)
    dit.cfm.estimator.setup_caches(max_batch_size=1, max_seq_length=8192)

    camp_path = SEED_VC / "campplus_cn_common.bin"
    if not camp_path.is_file():
        print(f"[zsvc] {camp_path} is missing", file=sys.stderr, flush=True)
        raise kit.OpError(
            "model_missing",
            "Native accent is missing a file. Install it again in Settings > Modules.",
            reason="native_accent_missing",
        )
    camp = CAMPPlus(feat_dim=80, embedding_size=192)
    camp.load_state_dict(torch.load(camp_path, map_location="cpu"))
    camp.eval().to(dev)

    voc = bigvgan.BigVGAN(bigvgan.load_hparams_from_json(_need("bigvgan", "config.json")), use_cuda_kernel=False)
    voc.load_state_dict(torch.load(_need("bigvgan", "bigvgan_generator.pt"), map_location="cpu")["generator"])
    voc.remove_weight_norm()
    voc = voc.eval().to(dev)

    wdir = MODELS / "whisper-small"
    _need("whisper-small", "model.safetensors")
    wm = WhisperModel.from_pretrained(wdir, torch_dtype=torch.float16 if half else torch.float32)
    del wm.decoder
    wm = wm.eval().to(dev)
    wfe = AutoFeatureExtractor.from_pretrained(wdir)

    sp = config["preprocess_params"]["spect_params"]
    mel_args = {
        "n_fft": sp["n_fft"],
        "win_size": sp["win_length"],
        "hop_size": sp["hop_length"],
        "num_mels": sp["n_mels"],
        "sampling_rate": SR,
        "fmin": sp.get("fmin", 0),
        "fmax": None,
        "center": False,
    }
    _state["model"] = {
        "dit": dit,
        "camp": camp,
        "voc": voc,
        "wm": wm,
        "wfe": wfe,
        "device": dev,
        "half": half,
        "mel": lambda x: mel_spectrogram(x, **mel_args),
    }
    worker.log(f"Seed-VC loaded on {dev} in {time.time() - t0:.1f}s ({_vram_gb()} GB VRAM reserved)")
    return {"load_s": round(time.time() - t0, 2), "device": str(dev), "vram_gb": _vram_gb()}


def _semantic(m, w16):
    """Whisper-small encoder features (50 per second) of 16 kHz audio of at most 30 s."""
    inp = m["wfe"]([w16.squeeze(0).cpu().numpy()], return_tensors="pt", return_attention_mask=True, sampling_rate=16000)
    feats = m["wm"]._mask_input_features(inp.input_features, attention_mask=inp.attention_mask).to(m["device"])
    out = m["wm"].encoder(feats.to(m["wm"].encoder.dtype), return_dict=True)
    return out.last_hidden_state.float()[:, : w16.size(-1) // 320 + 1]


def _semantic_long(m, w16):
    """Encoder features of any length: 30 s windows overlapping by 5 s (upstream's scheme)."""
    if w16.size(-1) <= 16000 * 30:
        return _semantic(m, w16)
    parts, buf, pos = [], None, 0
    while pos < w16.size(-1):
        chunk = (
            w16[:, pos : pos + 16000 * 30] if buf is None else torch.cat([buf, w16[:, pos : pos + 16000 * 25]], dim=-1)
        )
        s = _semantic(m, chunk)
        parts.append(s if buf is None else s[:, 50 * 5 :])
        buf = chunk[:, -16000 * 5 :]
        pos += 16000 * 30 if pos == 0 else chunk.size(-1) - 16000 * 5
        worker.check_cancel()
    return torch.cat(parts, dim=1)


def _load(path, max_s=None):
    import librosa

    x, _ = librosa.load(path, sr=SR, mono=True, duration=max_s)
    if len(x) < SR // 4:
        raise kit.OpError("bad_request", "The recording is too short to convert.", reason="too_short_to_convert")
    return x


def _loudness(x):
    """In LUFS; a clip shorter than its 0.4 s blocks is repeated."""
    x = torch.tensor(np.resize(x, max(len(x), SR // 2)))[None]
    return float(torchaudio.functional.loudness(x, SR))


def _leveled(y, loudness):
    """Seed-VC speaks up to 6 dB louder than the recording it copies, and its peaks then went over the limit."""
    peak = float(np.abs(y).max())
    return y if peak == 0 else y * min(1.0, 10 ** ((loudness - _loudness(y)) / 20), 0.99 / peak)


def _prompt(m, ref):
    st = Path(ref).stat()
    key = (Path(ref).absolute(), st.st_mtime_ns, st.st_size)
    if key in _prompts:
        _prompts.move_to_end(key)
        return _prompts[key]
    dev = m["device"]
    x = _load(ref, REF_MAX_S)
    r = torch.tensor(x)[None].to(dev)
    r16 = torchaudio.functional.resample(r, SR, 16000)
    mel2 = m["mel"](r.float())
    s_ori = _semantic(m, r16)
    fb = torchaudio.compliance.kaldi.fbank(r16, num_mel_bins=80, dither=0, sample_frequency=16000)
    style = m["camp"]((fb - fb.mean(dim=0, keepdim=True))[None])
    pc = m["dit"].length_regulator(s_ori, ylens=torch.LongTensor([mel2.size(2)]).to(dev), n_quantizers=3, f0=None)[0]
    _prompts[key] = (pc, mel2, style, _loudness(x))
    while len(_prompts) > PROMPT_CACHE:
        _prompts.popitem(last=False)
    return _prompts[key]


def _crossfade(a, b, n):
    fade_out = np.cos(np.linspace(0, np.pi / 2, n)) ** 2
    fade_in = np.cos(np.linspace(np.pi / 2, 0, n)) ** 2
    k = min(len(b), n)
    b = b.copy()
    b[:k] = b[:k] * fade_in[:k] + (a[-n:] * fade_out)[:k]
    return b


def _convert(m, x, prompt, steps, cfg):
    """``x`` (22.05 kHz float32 numpy) in the timbre of ``prompt`` (``_prompt``): float32 numpy of the same length."""
    dev = m["device"]
    pc, mel2, style, loudness = prompt
    x = torch.tensor(x)[None].to(dev)
    s_alt = _semantic_long(m, torchaudio.functional.resample(x, SR, 16000))
    n_frames = m["mel"](x.float()).size(2)
    cond = m["dit"].length_regulator(s_alt, ylens=torch.LongTensor([n_frames]).to(dev), n_quantizers=3, f0=None)[0]
    window = max(CONTEXT_FRAMES - mel2.size(2), 4 * OVERLAP_FRAMES)
    overlap = OVERLAP_FRAMES * HOP
    pieces, prev, done = [], None, 0
    while done < cond.size(1):
        worker.check_cancel()
        chunk = cond[:, done : done + window]
        last = done + window >= cond.size(1)
        cat = torch.cat([pc, chunk], dim=1)
        amp = torch.autocast(device_type=dev.type, dtype=torch.float16) if m["half"] else _Null()
        with amp:
            vm = m["dit"].cfm.inference(
                cat, torch.LongTensor([cat.size(1)]).to(dev), mel2, style, None, steps, inference_cfg_rate=cfg
            )[:, :, mel2.size(-1) :]
        w = m["voc"](vm.float()).squeeze().float().cpu().numpy()
        if prev is None and last:
            pieces.append(w)
            break
        if prev is None:
            pieces.append(w[:-overlap])
        elif last:
            pieces.append(_crossfade(prev, w, overlap))
            break
        else:
            pieces.append(_crossfade(prev, w[:-overlap], overlap))
        prev = w[-overlap:]
        done += vm.size(2) - OVERLAP_FRAMES
    _state["ran"] = True
    return _leveled(np.concatenate(pieces), loudness).astype(np.float32)


@torch.no_grad()
def op_convert(req):
    t0 = time.time()
    src, out, ref = req.get("in"), req.get("out"), req.get("ref")
    if not (src and out and ref):
        raise kit.OpError("bad_request", "'in', 'out' and 'ref' are required")
    for p in (src, ref):
        if not Path(p).is_file():
            raise kit.OpError("bad_request", f"{p} does not exist")
    steps = int(req.get("steps") or STEPS)
    cfg = float(req.get("cfg", CFG))
    op_load()
    m = _state["model"]
    prompt = _prompt(m, ref)
    worker.check_cancel()
    y = _convert(m, _load(src), prompt, steps, cfg)
    Path(out).absolute().parent.mkdir(parents=True, exist_ok=True)
    kit.write_audio(sf, out, y, SR, subtype="PCM_16")
    return {"elapsed": round(time.time() - t0, 3), "duration_s": round(len(y) / SR, 3), "sr": SR}


class _Null:
    def __enter__(self):
        return self

    def __exit__(self, *_):
        return False


@torch.no_grad()
def op_warm(req):
    t0 = time.time()
    ref = req.get("ref")
    if not ref or not Path(ref).is_file():
        raise kit.OpError("bad_request", "'ref' must be an existing file")
    op_load()
    m = _state["model"]
    prompt = _prompt(m, ref)
    if not _state["ran"]:  # the first DiT and vocoder run costs more (measured: +0.2 s alone, +0.8 s next to OmniVoice)
        _convert(m, _load(ref, 1.5), prompt, WARM_STEPS, CFG)
    return {"elapsed_s": round(time.time() - t0, 2)}


def op_release(_req=None):
    had = _state["model"] is not None
    _state["model"] = None
    _state["ran"] = False
    _prompts.clear()
    gc.collect()
    kit.gpu_release_cache()
    if had:
        worker.log(f"models released ({_vram_gb()} GB VRAM still reserved)")
    return {}


def op_status(_req=None):
    return {"loaded": _state["model"] is not None, "vram_gb": _vram_gb()}


def _idle_unload():
    if _state["model"] is None:
        return None
    op_release()
    return {"event": "unloaded", "reason": "idle"}


OPS = {"load": op_load, "convert": op_convert, "warm": op_warm, "release": op_release, "status": op_status}
if HOST:
    worker = HOST["worker"]
else:
    idle = [(args.unload_after, _idle_unload)] if args.unload_after > 0 else []
    if kit.IDLE_EXIT_S > 0:
        idle.append((kit.IDLE_EXIT_S, "exit"))
    worker = kit.Worker("zsvc", INP, OUT, {**OPS, "ping": lambda _req: {}}, idle=idle)
    try:
        worker.run()
    except BaseException as exc:
        worker.send({"event": "fatal", "error": f"{type(exc).__name__}: {exc}"})
        sys.stderr.flush()
        os._exit(1)
    sys.stderr.flush()
    os._exit(0)  # do not wait for CUDA teardown or the stdin reader thread
