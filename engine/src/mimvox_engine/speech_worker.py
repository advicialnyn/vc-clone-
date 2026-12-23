"""Speech worker: Whisper, Mel-Band RoFormer, Bandit v2, Nemotron 3 Diarization with MossFormer2, and Inworld Voice
Isolator. Standalone: imports nothing from ``mimvox_engine``.

    python -I speech_worker.py --models-root <data>/runtime/models [<runtime>/models]

Wire format: ``worker_kit.py``.

Ops (all params optional unless stated):
  load_asr    {"model":"turbo","allow_cuda":true}                              -> {"device","half","model","load_s"}
  transcribe  {"audio":"<.npy 16 kHz mono float32>"(required),"language":null|"uk","model":"turbo","allow_cuda":true,
               "omniasr":false}
              -> {"language","device","model","segments":[{start,end,text,words}]}
              ("omniasr": Omnilingual instead of Whisper, for a language of ``omniasr.LANGUAGES``)
  detect_language {"audio":"<.npy 16 kHz mono float32>"(required),"windows":[[start_s,end_s],...],"model":"turbo",
                   "allow_cuda":true}
              -> {"device","windows":[{"start","end","probs":{"<code>":p}}]} (each window's 5 likeliest languages)
  separate_vocals {"audio":"<.npy 44.1 kHz float32, mono (n,) or (channels, n)>"(required),"out":"<.npy to write>"
                   (required),"background_out":null|"<.npy>","allow_cuda":true,"mps":false}
                                                                               -> {"device","seconds","channels",
                                                                                   "elapsed_s","peak_vram_gb"}
                   (vocals in "out", the rest in "background_out", both shaped like "audio")
  separate_tracks {"audio":"<.npy 48 kHz float32 (channels, n)>"(required),"out":{"speech","music","effects":"<.npy>"}
                   (required),"allow_cuda":true,"mps":false}         -> {"device","seconds","channels","elapsed_s",
                                                                         "peak_vram_gb"}
                   (each "out" shaped like "audio"; the three add up to about it)
  separate_speakers {"audio":"<.npy 48 kHz float32 (channels, n), speech>"(required),"out":"<folder>"(required),
                   "allow_cuda":true,"mps":false}                    -> {"device","files":["<.npy>",...],"overlaps",
                                                                         "elapsed_s","peak_vram_gb"}
                   (one file for each person, in the order they first speak, shaped like "audio"; they add up to it)
  denoise     {"audio":"<.wav>"(required),"out":"<.wav to write>"(required),"gpu":null|"cuda"|"xpu"|"mps"}
              -> {"device","mode","seconds","elapsed_s"}
                   ("out" holds "audio" without its background noise, mono, at the same rate and length)
  release_gpu / unload                                                         -> {"free_gb"}
  status                                                                       -> {"asr","sep","denoise","rss_gb",
                                                                                   "peak_rss_gb","free_gb"}
Progress replies: {"id":N,"progress":{"stage":"load_model|transcribe|detect_language|separate|split|
speakers","pct":0-100}}.
Events: {"event":"ready"}, {"event":"unloaded","reason":"idle"} (models dropped after UNLOAD_S idle),
{"event":"exit","reason":"idle"} (the process exits after EXIT_S idle).
"""

import argparse
import contextlib
import gc
import importlib.util
import os
import sys
import time
import types
from pathlib import Path

HERE = Path(__file__).absolute().parent


def _load(name):
    spec = importlib.util.spec_from_file_location(f"mimvox_{name}", HERE / f"{name}.py")
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


kit = _load("worker_kit")
whisper_half = _load("whisper_half")
omniasr = _load("omniasr")
INP, OUT = kit.open_channels()  # protocol on private descriptors; library prints go to stderr

ap = argparse.ArgumentParser()
ap.add_argument("--models-root", nargs="+", required=True)
args = ap.parse_args()

UNLOAD_S = float(os.environ.get("MIMVOX_SPEECH_UNLOAD_S", "180"))
EXIT_S = float(os.environ.get("MIMVOX_SPEECH_EXIT_S", "600"))
WHISPER_DIR = kit.find_file(args.models_root, Path("whisper") / "large-v3-turbo.pt").parent
OMNIASR_DIR = kit.find_file(args.models_root, Path(omniasr.DIR) / "model.safetensors").parent
SEP_PATH = kit.find_file(args.models_root, Path("mel-band-roformer") / "MelBandRoformer.ckpt")
SEP_OVERLAP_S = 1.0
TRACKS_PATH = kit.find_file(args.models_root, Path("bandit-v2") / "checkpoint-multi.ckpt")
DIARIZE_DIR = kit.find_file(args.models_root, Path("nemotron-3-diarization") / "model.safetensors").parent
MOSS_PATH = kit.find_file(args.models_root, Path("mossformer2") / "last_best_checkpoint.pt")
# Inworld Voice Isolator: setup downloads the offline checkpoint on a GPU and the realtime one on a CPU.
DENOISE_PATH = kit.find_file(args.models_root, Path("voice-isolator") / "denoiser.safetensors")
# The offline model's default 8 s pieces peaked at 6.4 GB VRAM (7.3 GB RAM on a CPU); 2 s pieces at 1.8 GB (2.5 GB),
# as fast and the same to the ear.
DENOISE_CHUNK_S = 2.0
LANG_TOP = 5

Cancelled = kit.Cancelled
OpError = kit.OpError
WORKER = None


def log(msg):
    print(f"[speech] {msg}", file=sys.stderr, flush=True)


def check_cancel():
    WORKER.check_cancel()


def progress(stage, pct):
    WORKER.progress({"stage": stage, "pct": round(float(pct), 1)})


def _torch():
    import torch

    return torch


def free_vram_gb():
    try:
        api = kit.accel(_torch())
        if api is not None:
            return kit.memory_info(api)[0] / 2**30
    except Exception:
        pass
    return 0.0


def rss_gb():
    try:
        if os.name == "nt":
            import ctypes
            from ctypes import wintypes

            class C(ctypes.Structure):
                _fields_ = [
                    ("cb", wintypes.DWORD),
                    ("PageFaultCount", wintypes.DWORD),
                    ("PeakWorkingSetSize", ctypes.c_size_t),
                    ("WorkingSetSize", ctypes.c_size_t),
                    ("QuotaPeakPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaPeakNonPagedPoolUsage", ctypes.c_size_t),
                    ("QuotaNonPagedPoolUsage", ctypes.c_size_t),
                    ("PagefileUsage", ctypes.c_size_t),
                    ("PeakPagefileUsage", ctypes.c_size_t),
                ]

            c = C()
            c.cb = ctypes.sizeof(c)
            k32 = ctypes.windll.kernel32
            k32.GetCurrentProcess.restype = ctypes.c_void_p
            ctypes.windll.psapi.GetProcessMemoryInfo.argtypes = [ctypes.c_void_p, ctypes.c_void_p, wintypes.DWORD]
            if ctypes.windll.psapi.GetProcessMemoryInfo(k32.GetCurrentProcess(), ctypes.byref(c), c.cb):
                return c.WorkingSetSize / 2**30, c.PeakWorkingSetSize / 2**30
            return 0.0, 0.0
        with Path("/proc/self/status").open() as f:
            vals = {ln.split(":")[0]: int(ln.split()[1]) for ln in f if ln.startswith(("VmRSS", "VmHWM"))}
        return vals.get("VmRSS", 0) / 2**20, vals.get("VmHWM", 0) / 2**20
    except Exception:
        return 0.0, 0.0


def trim_working_set():
    if os.name != "nt":
        return
    try:
        import ctypes

        k32 = ctypes.windll.kernel32
        k32.GetCurrentProcess.restype = ctypes.c_void_p
        ctypes.windll.psapi.EmptyWorkingSet.argtypes = [ctypes.c_void_p]
        ctypes.windll.psapi.EmptyWorkingSet(k32.GetCurrentProcess())
    except Exception:
        pass


def collect():
    gc.collect()
    gc.collect()
    kit.gpu_release_cache()
    trim_working_set()


class Slot:
    def __init__(self, key, obj, device, aux=None, half=False):
        self.key, self.obj, self.device, self.aux, self.half = key, obj, device, aux, half


ASR = [None]
OMNI = [None]
SEP = [None]
TRACKS = [None]
SPEAKERS = [None]
DENOISE = [None]
_half_broken = [False]  # the fp16 Whisper loader failed once: use the stock loader from then on


def unload(which):
    slot = which[0]
    which[0] = None
    if slot is not None:
        slot.obj = slot.aux = None
    del slot
    collect()


def unload_all(reason=""):
    had = any(slot[0] is not None for slot in (ASR, OMNI, SEP, TRACKS, SPEAKERS, DENOISE))
    unload(ASR)
    unload(OMNI)
    unload(SEP)
    unload(TRACKS)
    unload(SPEAKERS)
    unload(DENOISE)
    collect()
    if had:
        log(f"models unloaded ({reason or 'requested'}); {free_vram_gb():.1f} GB VRAM free")
    return had


def place(load, allow_cuda, *others, cpu=True):
    """``load(device)`` on the GPU; when the card is out of memory the other models on it leave one by one and it is
    tried again, then on the processor (``cpu=False``: None instead). Returns ``(what load returned, device)``.
    Where only the GPU may be used, a full card is ``no_vram``: the engine frees the other workers' and asks again."""
    gpu = kit.gpu_device(_torch()) if allow_cuda else None
    if gpu is not None:
        on_card = [o for o in others if o[0] is not None and o[0].device == gpu]
        while True:
            kit.gpu_fence(start=True)
            try:
                return load(gpu), gpu
            except Exception as exc:
                if not kit.is_vram_error(exc) and not kit.is_commit_error(exc):
                    raise
            collect()
            if not on_card:
                break
            unload(on_card.pop())
        if cpu and kit.gpu_only():
            raise OpError("no_vram", kit.NO_VRAM, reason="no_vram")
        log("the graphics card has no room for it" + (": using the CPU" if cpu else ""))
    if not cpu:
        return None, None
    kit.refuse_processor()
    for other in others:
        if other[0] is not None and other[0].device == "cpu":
            unload(other)
    return load("cpu"), "cpu"


class Bar:
    """Stands in for tqdm inside whisper: reports progress and honours cancel."""

    stage = "load_model"

    def __init__(self, total=None, **_):
        self.total, self.n = max(int(total or 1), 1), 0

    def update(self, n=1):
        check_cancel()
        self.n += n
        progress(Bar.stage, 100.0 * min(self.n / self.total, 1.0))

    def __enter__(self):
        return self

    def __exit__(self, *exc):
        return None


def _patch_whisper(whisper):
    import inspect

    tr_mod = sys.modules["whisper.transcribe"]  # (the package attribute `whisper.transcribe` is the function)
    ns = types.SimpleNamespace(tqdm=Bar)
    tr_mod.tqdm = ns
    whisper.tqdm = ns if inspect.ismodule(getattr(whisper, "tqdm", None)) else Bar


def _load_whisper_half(whisper, name, device):
    return whisper_half.load(whisper, name, WHISPER_DIR, device)


def ensure_asr(name, allow_cuda):
    slot = ASR[0]
    if slot is not None and slot.key == name:
        progress("load_model", 100)
        return slot
    unload(ASR)
    unload(OMNI)
    torch = _torch()
    import whisper

    _patch_whisper(whisper)
    Bar.stage = "load_model"
    if kit.no_downloads() or WHISPER_DIR.parent != Path(args.models_root[0]):
        kit.keep_whisper_from_downloading(whisper)
    else:
        WHISPER_DIR.mkdir(parents=True, exist_ok=True)
    progress("load_model", 0)
    t0 = time.time()

    def load(dev):
        if dev in kit.GPUS and not _half_broken[0]:
            try:
                return _load_whisper_half(whisper, name, dev), True
            except Exception as exc:
                if kit.is_vram_error(exc) or isinstance(exc, OpError):
                    raise
                log(f"fp16 loader failed ({type(exc).__name__}: {exc}); using the stock loader")
                _half_broken[0] = True
                collect()
        if dev in kit.GPUS:
            with torch.device(dev):
                return whisper.load_model(name, device=dev, download_root=WHISPER_DIR), False
        return whisper.load_model(name, device="cpu", download_root=WHISPER_DIR), False

    (model, half), device = place(load, allow_cuda, SEP)
    collect()
    log(
        f"whisper {name} loaded on {device}{' (fp16 weights)' if half else ''} in {time.time() - t0:.1f}s; "
        f"{free_vram_gb():.1f} GB VRAM free"
    )
    progress("load_model", 100)
    ASR[0] = Slot(name, model, device, half=half)
    return ASR[0]


def op_load_asr(req):
    check_cancel()
    t0 = time.time()
    slot = ensure_asr(req.get("model", "turbo"), req.get("allow_cuda", True))
    return {"device": slot.device, "half": slot.half, "model": slot.key, "load_s": round(time.time() - t0, 2)}


def ensure_omniasr(allow_cuda):
    if OMNI[0] is not None:
        return OMNI[0]
    unload(ASR)
    progress("load_model", 0)
    t0 = time.time()
    model, device = place(lambda dev: omniasr.Model(OMNIASR_DIR, dev, half=dev in kit.GPUS), allow_cuda, SEP)
    log(f"Omnilingual loaded on {device} in {time.time() - t0:.1f}s; {free_vram_gb():.1f} GB VRAM free")
    progress("load_model", 100)
    OMNI[0] = Slot("omniasr", model, device)
    return OMNI[0]


def _transcribe_omniasr(audio, language, allow):
    for _attempt in (1, 2):
        check_cancel()
        slot = ensure_omniasr(allow)
        progress("transcribe", 0)
        t1 = time.time()
        try:
            segs = slot.obj.transcribe(audio, language, check_cancel)
            break
        except Cancelled:
            raise
        except Exception as exc:
            if slot.device not in kit.GPUS or not kit.is_vram_error(exc) or kit.gpu_only():
                raise
            log("out of VRAM while transcribing: retrying on the CPU")
            unload(OMNI)
            allow = False
    log(f"Omnilingual transcribed {len(audio) / 16000:.1f}s of audio in {time.time() - t1:.1f}s on {slot.device}")
    progress("transcribe", 100)
    return {"language": language, "device": slot.device, "model": "omniasr", "segments": segs}


def op_transcribe(req):
    import numpy as np

    audio = np.load(req["audio"])
    if req.get("omniasr") and req.get("language") in omniasr.LANGUAGES:
        return _transcribe_omniasr(audio, req["language"], req.get("allow_cuda", True))
    import whisper

    name = req.get("model", "turbo")
    allow = req.get("allow_cuda", True)
    for attempt in (1, 2, 3):
        check_cancel()
        slot = ensure_asr(name, allow)
        Bar.stage = "transcribe"
        progress("transcribe", 0)
        t1 = time.time()
        try:
            res = whisper.transcribe(
                slot.obj,
                audio,
                language=req.get("language"),
                task="transcribe",
                fp16=(slot.device in kit.GPUS),
                verbose=False,
                condition_on_previous_text=False,
                word_timestamps=True,
            )
            break
        except Cancelled:
            raise
        except Exception as exc:
            if slot.device in kit.GPUS and kit.is_vram_error(exc):
                if kit.gpu_only():
                    raise
                log("out of VRAM while transcribing: retrying on the CPU")
                unload(ASR)
                allow = False
                continue
            if attempt < 3 and slot.half:  # the fp16 weights did not work here: reload the stock way and retry
                log(f"fp16 transcription failed ({type(exc).__name__}: {exc}); reloading with the stock loader")
                _half_broken[0] = True
                unload(ASR)
                continue
            raise
    log(f"whisper transcribed {len(audio) / 16000:.1f}s of audio in {time.time() - t1:.1f}s on {slot.device}")
    progress("transcribe", 100)
    return {
        "language": res.get("language"),
        "device": slot.device,
        "model": name,
        "segments": [
            {
                "start": float(s["start"]),
                "end": float(s["end"]),
                "text": str(s["text"]),
                "words": [
                    [round(float(w["start"]), 2), round(float(w["end"]), 2), str(w["word"]).strip()]
                    for w in s.get("words") or []
                ],
            }
            for s in res.get("segments", [])
        ],
    }


def _window_languages(slot, audio, spans):
    torch = _torch()
    import numpy as np
    import whisper

    model = slot.obj
    half = next(model.parameters()).dtype == torch.float16
    out = []
    for k, (a, b) in enumerate(spans):
        check_cancel()
        clip = np.ascontiguousarray(audio[int(a * 16000) : int(b * 16000)], dtype=np.float32)
        if len(clip) == 0:
            continue
        mel = whisper.log_mel_spectrogram(whisper.pad_or_trim(torch.from_numpy(clip)), n_mels=model.dims.n_mels)
        mel = mel.to(model.device)
        _, probs = model.detect_language(mel.half() if half else mel)
        top = sorted(probs.items(), key=lambda kv: -kv[1])[:LANG_TOP]
        out.append({"start": float(a), "end": float(b), "probs": {c: round(float(p), 4) for c, p in top}})
        progress("detect_language", 100.0 * (k + 1) / len(spans))
    return out


def op_detect_language(req):
    import numpy as np

    audio = np.load(req["audio"])
    spans = req.get("windows") or [[0.0, len(audio) / 16000]]
    name = req.get("model", "turbo")
    allow = req.get("allow_cuda", True)
    for attempt in (1, 2):
        check_cancel()
        slot = ensure_asr(name, allow)
        progress("detect_language", 0)
        t1 = time.time()
        try:
            windows = _window_languages(slot, audio, spans)
            break
        except Cancelled:
            raise
        except Exception as exc:
            if attempt == 1 and slot.half:
                log(f"fp16 language detection failed ({type(exc).__name__}: {exc}); reloading with the stock loader")
                _half_broken[0] = True
                unload(ASR)
                continue
            raise
    log(f"whisper heard the language of {len(windows)} window(s) in {time.time() - t1:.1f}s on {slot.device}")
    return {"device": slot.device, "windows": windows}


def ensure_sep(allow_cuda, mps=False, force_cpu=False):
    slot = SEP[0]
    if slot is not None and (not force_cpu or slot.device == "cpu"):
        progress("load_model", 100)
        return slot
    unload(SEP)
    if not SEP_PATH.is_file():
        log(f"{SEP_PATH} is missing")
        raise OpError(
            "model_missing",
            "The music-removal model is not installed. Install Music removal in Settings > Modules.",
            reason="music_removal_missing",
        )
    progress("load_model", 0)
    t0 = time.time()
    roformer = _load("mel_roformer")
    if mps and not force_cpu and kit.pick_device(_torch(), "mps") == "mps":
        model, device = roformer.load(SEP_PATH, "mps"), "mps"
    else:
        model, device = place(lambda dev: roformer.load(SEP_PATH, dev), allow_cuda and not force_cpu, ASR)
    collect()
    half = device in kit.GPUS and kit.accel(_torch()).is_bf16_supported(including_emulation=False)
    log(
        f"Mel-Band RoFormer loaded on {device}{' (bf16)' if half else ''} in {time.time() - t0:.1f}s; "
        f"{free_vram_gb():.1f} GB VRAM free"
    )
    progress("load_model", 100)
    SEP[0] = Slot("roformer", model, device, aux=roformer, half=half)
    return SEP[0]


def _separate(slot, mix, vocals_out, rest_out=None):
    """Writes into zero-filled memory-mapped arrays, so a long file need not fit in RAM. The model takes stereo: a mono
    signal is fed on both channels and the two outputs are averaged."""
    import math

    import numpy as np

    torch = _torch()
    chans, n = int(mix.shape[0]), int(mix.shape[1])
    seg = int(slot.aux.SEGMENT_S * slot.aux.SAMPLE_RATE)
    stride = seg - int(SEP_OVERLAP_S * slot.aux.SAMPLE_RATE)
    half = seg // 2
    weight = np.concatenate([np.arange(1, half + 1), np.arange(seg - half, 0, -1)]).astype(np.float32)
    weight /= weight.max()
    starts = [i * stride for i in range(max(math.ceil((n - seg) / stride), 0) + 1)]
    total = np.zeros(n, dtype=np.float32)
    progress("separate", 0)
    with torch.inference_mode():
        for i, s in enumerate(starts):
            check_cancel()
            x = torch.from_numpy(np.array(mix[:, s : s + seg], dtype=np.float32))
            length = int(x.shape[1])
            x = torch.nn.functional.pad(x, (0, seg - length)).expand(2, seg)
            voc = slot.obj(x[None], half=slot.half)[0]
            if chans == 1:
                voc = voc.mean(0, keepdim=True)
            w = weight[:length]
            vocals_out[:, s : s + length] += voc[:, :length].numpy() * w
            total[s : s + length] += w
            progress("separate", 100.0 * (i + 1) / len(starts))
    step = slot.aux.SAMPLE_RATE * 60  # a memory-mapped input stays on disk
    for a in range(0, n, step):
        vocals_out[:, a : a + step] /= total[a : a + step]
        if rest_out is not None:
            rest_out[:, a : a + step] = mix[:, a : a + step] - vocals_out[:, a : a + step]


def _open_out(path, shape):
    import numpy as np

    path = Path(path)
    return np.lib.format.open_memmap(path.with_name(path.name + ".part.npy"), mode="w+", dtype=np.float32, shape=shape)


def _release_outs(outs):
    """Windows cannot rename or delete a mapped file: unmap before."""
    for arr in outs:
        arr.flush()
    names = [arr.filename for arr in outs]
    outs.clear()
    collect()
    return names


def op_separate_vocals(req):
    import traceback

    import numpy as np

    torch = _torch()
    audio = np.load(req["audio"], mmap_mode="r")
    if audio.ndim not in (1, 2) or (audio.ndim == 2 and audio.shape[0] not in (1, 2)):
        raise OpError("bad_request", "'audio' must hold mono samples or (channels, samples) with 1 or 2 channels")
    mix = audio.reshape(1, -1) if audio.ndim == 1 else audio
    dests = [req["out"]] + ([req["background_out"]] if req.get("background_out") else [])
    allow = req.get("allow_cuda", True)
    force_cpu = False
    for attempt in (1, 2):
        check_cancel()
        slot = ensure_sep(allow, bool(req.get("mps")), force_cpu)
        if slot.device in kit.GPUS:
            kit.accel(torch).reset_peak_memory_stats()
        t1 = time.time()
        outs = [_open_out(d, audio.shape) for d in dests]
        try:
            _separate(slot, mix, *[o.reshape(mix.shape) for o in outs])
            break
        except BaseException as exc:
            traceback.clear_frames(exc.__traceback__)  # the frames hold views of the mapped files
            for name in _release_outs(outs):
                with contextlib.suppress(OSError):
                    Path(name).unlink()
            retry = isinstance(exc, torch.OutOfMemoryError) if slot.device in kit.GPUS else slot.device == "mps"
            if attempt == 2 or not retry or not isinstance(exc, Exception) or isinstance(exc, Cancelled):
                raise
            if kit.gpu_only():
                raise
            log(f"separating failed on {slot.device} ({type(exc).__name__}: {exc}): retrying on the CPU")
            unload(SEP)
            force_cpu = True
    elapsed = time.time() - t1
    peak = kit.accel(torch).max_memory_allocated() / 2**30 if slot.device in kit.GPUS else 0.0
    for tmp, dest in zip(_release_outs(outs), dests):
        Path(tmp).replace(dest)
    seconds = mix.shape[1] / slot.aux.SAMPLE_RATE
    log(
        f"separated {seconds:.1f}s of {mix.shape[0]}-channel audio in {elapsed:.1f}s on {slot.device}"
        + (f" (peak {peak:.2f} GB VRAM)" if peak else "")
    )
    progress("separate", 100)
    return {
        "device": slot.device,
        "seconds": round(seconds, 2),
        "channels": int(mix.shape[0]),
        "elapsed_s": round(elapsed, 2),
        "peak_vram_gb": round(peak, 2),
    }


def ensure_tracks(allow_cuda, mps=False, force_cpu=False):
    slot = TRACKS[0]
    if slot is not None and (not force_cpu or slot.device == "cpu"):
        progress("load_model", 100)
        return slot
    unload(TRACKS)
    if not TRACKS_PATH.is_file():
        log(f"{TRACKS_PATH} is missing")
        raise OpError(
            "model_missing",
            "The track-splitting model is not installed. Install Speech, music and effects in Settings > Modules.",
            reason="tracks_missing",
        )
    progress("load_model", 0)
    t0 = time.time()
    bandit = _load("bandit")
    if mps and not force_cpu and kit.pick_device(_torch(), "mps") == "mps":
        model, device = bandit.load(TRACKS_PATH, "mps"), "mps"
    else:
        model, device = place(lambda dev: bandit.load(TRACKS_PATH, dev), allow_cuda and not force_cpu, ASR, OMNI, SEP)
    collect()
    log(f"Bandit v2 loaded on {device} in {time.time() - t0:.1f}s; {free_vram_gb():.1f} GB VRAM free")
    progress("load_model", 100)
    TRACKS[0] = Slot("bandit", model, device, aux=bandit)
    return TRACKS[0]


def _split(slot, mix, outs):
    """Hann-windowed pieces overlapping by three quarters, written into zero-filled memory-mapped arrays; the first
    piece starts before the audio so every sample is covered as often as the middle ones."""
    import numpy as np

    torch = _torch()
    chans, n = int(mix.shape[0]), int(mix.shape[1])
    rate = slot.aux.SAMPLE_RATE
    seg, hop = int(slot.aux.SEGMENT_S * rate), int(slot.aux.HOP_S * rate)
    window = (np.hanning(seg) + 1e-4).astype(np.float32)
    starts = list(range(hop - seg, n, hop))
    total = np.zeros(n, dtype=np.float32)
    progress("split", 0)
    with torch.inference_mode():
        for i, s in enumerate(starts):
            check_cancel()
            a, b = max(s, 0), min(s + seg, n)
            piece = np.zeros((chans, seg), dtype=np.float32)
            piece[:, a - s : b - s] = mix[:, a:b]
            got = slot.obj(torch.from_numpy(piece).to(slot.device))
            w = window[a - s : b - s]
            for name, out in outs.items():
                out[:, a:b] += got[name][:, a - s : b - s].float().cpu().numpy() * w
            total[a:b] += w
            progress("split", 100.0 * (i + 1) / len(starts))
    step = rate * 60  # a memory-mapped input stays on disk
    for a in range(0, n, step):
        for out in outs.values():
            out[:, a : a + step] /= total[a : a + step]


def op_separate_tracks(req):
    import traceback

    import numpy as np

    torch = _torch()
    audio = np.load(req["audio"], mmap_mode="r")
    if audio.ndim != 2 or audio.shape[0] not in (1, 2):
        raise OpError("bad_request", "'audio' must hold (channels, samples) with 1 or 2 channels")
    dests = req["out"]
    if not isinstance(dests, dict) or set(dests) != {"speech", "music", "effects"}:
        raise OpError("bad_request", "'out' must name a file for speech, music and effects")
    names = ("speech", "music", "effects")
    allow = req.get("allow_cuda", True)
    force_cpu = False
    for attempt in (1, 2):
        check_cancel()
        slot = ensure_tracks(allow, bool(req.get("mps")), force_cpu)
        if slot.device in kit.GPUS:
            kit.accel(torch).reset_peak_memory_stats()
        t1 = time.time()
        outs = [_open_out(dests[name], audio.shape) for name in names]
        try:
            _split(slot, audio, dict(zip(names, outs)))
            break
        except BaseException as exc:
            traceback.clear_frames(exc.__traceback__)  # the frames hold views of the mapped files
            for name in _release_outs(outs):
                with contextlib.suppress(OSError):
                    Path(name).unlink()
            retry = isinstance(exc, torch.OutOfMemoryError) if slot.device in kit.GPUS else slot.device == "mps"
            if attempt == 2 or not retry or not isinstance(exc, Exception) or isinstance(exc, Cancelled):
                raise
            if kit.gpu_only():
                raise
            log(f"splitting failed on {slot.device} ({type(exc).__name__}: {exc}): retrying on the CPU")
            unload(TRACKS)
            force_cpu = True
    elapsed = time.time() - t1
    peak = kit.accel(torch).max_memory_allocated() / 2**30 if slot.device in kit.GPUS else 0.0
    for name, tmp in zip(names, _release_outs(outs)):
        Path(tmp).replace(dests[name])
    seconds = audio.shape[1] / slot.aux.SAMPLE_RATE
    log(
        f"split {seconds:.1f}s of {audio.shape[0]}-channel audio in {elapsed:.1f}s on {slot.device}"
        + (f" (peak {peak:.2f} GB VRAM)" if peak else "")
    )
    progress("split", 100)
    return {
        "device": slot.device,
        "seconds": round(seconds, 2),
        "channels": int(audio.shape[0]),
        "elapsed_s": round(elapsed, 2),
        "peak_vram_gb": round(peak, 2),
    }


def ensure_speakers(allow_cuda, mps=False, force_cpu=False):
    slot = SPEAKERS[0]
    if slot is not None and (not force_cpu or slot.device == "cpu"):
        return slot
    unload(SPEAKERS)
    if not (DIARIZE_DIR / "model.safetensors").is_file() or not MOSS_PATH.is_file():
        log(f"{DIARIZE_DIR} or {MOSS_PATH} is missing")
        raise OpError(
            "model_missing",
            "The track-splitting model is not installed. Install Speech, music and effects in Settings > Modules.",
            reason="tracks_missing",
        )
    from transformers import AutoModelForAudioFrameClassification, AutoProcessor

    t0 = time.time()
    moss = _load("mossformer2")

    def load(dev):
        finder = AutoModelForAudioFrameClassification.from_pretrained(DIARIZE_DIR, local_files_only=True)
        return finder.to(dev).eval(), moss.load(MOSS_PATH, dev)

    if mps and not force_cpu and kit.pick_device(_torch(), "mps") == "mps":
        models, device = load("mps"), "mps"
    else:
        models, device = place(load, allow_cuda and not force_cpu, ASR, OMNI, SEP, TRACKS)
    collect()
    processor = AutoProcessor.from_pretrained(DIARIZE_DIR, local_files_only=True)
    log(f"Nemotron 3 Diarization and MossFormer2 loaded on {device} in {time.time() - t0:.1f}s")
    SPEAKERS[0] = Slot("speakers", models, device, aux=processor)
    return SPEAKERS[0]


def op_separate_speakers(req):
    import traceback

    import numpy as np
    import soxr

    torch = _torch()
    speakers = _load("speakers")
    audio = np.load(req["audio"], mmap_mode="r")
    if audio.ndim != 2 or audio.shape[0] not in (1, 2):
        raise OpError("bad_request", "'audio' must hold (channels, samples) with 1 or 2 channels")
    folder = Path(req["out"])
    mono = soxr.resample(np.asarray(audio).mean(axis=0), speakers.SAMPLE_RATE, speakers.MODEL_RATE).astype(np.float32)
    progress("speakers", 0)
    force_cpu = False
    for attempt in (1, 2):
        check_cancel()
        slot = ensure_speakers(req.get("allow_cuda", True), bool(req.get("mps")), force_cpu)
        if slot.device in kit.GPUS:
            kit.accel(torch).reset_peak_memory_stats()
        finder, separator = slot.obj
        t1 = time.time()
        outs = []

        def separate(piece, separator=separator, device=slot.device):
            with torch.inference_mode():
                return separator(torch.from_numpy(piece).to(device)).float().cpu().numpy()

        try:
            count, owner, overlaps = speakers.plan(speakers.find(mono, slot.aux, finder, check_cancel))
            progress("speakers", 30)
            outs += [_open_out(folder / f"speaker-{k + 1}.npy", audio.shape) for k in range(count)]
            speakers.split(
                audio,
                count,
                owner,
                overlaps,
                outs,
                separate,
                check_cancel,
                lambda p: progress("speakers", 30 + 0.7 * p),
            )
            break
        except BaseException as exc:
            traceback.clear_frames(exc.__traceback__)  # the frames hold views of the mapped files
            for name in _release_outs(outs):
                with contextlib.suppress(OSError):
                    Path(name).unlink()
            retry = isinstance(exc, torch.OutOfMemoryError) if slot.device in kit.GPUS else slot.device == "mps"
            if attempt == 2 or not retry or not isinstance(exc, Exception) or isinstance(exc, Cancelled):
                raise
            if kit.gpu_only():
                raise
            log(f"separating the speakers failed on {slot.device} ({type(exc).__name__}: {exc}): retrying on the CPU")
            finder = separator = None
            unload(SPEAKERS)
            force_cpu = True
    elapsed = time.time() - t1
    peak = kit.accel(torch).max_memory_allocated() / 2**30 if slot.device in kit.GPUS else 0.0
    files = []
    for tmp in _release_outs(outs):
        files.append(str(tmp).removesuffix(".part.npy"))
        Path(tmp).replace(files[-1])
    log(
        f"{count} speakers with {len(overlaps)} overlaps in {elapsed:.1f}s on {slot.device}"
        + (f" (peak {peak:.2f} GB VRAM)" if peak else "")
    )
    progress("speakers", 100)
    return {
        "device": slot.device,
        "files": files,
        "overlaps": len(overlaps),
        "elapsed_s": round(elapsed, 2),
        "peak_vram_gb": round(peak, 2),
    }


def ensure_denoise(gpu):
    """The voice isolator on the graphics card only: without one the engine cleans with DPDFNet2."""
    path = DENOISE_PATH
    if not path.is_file():
        log(f"no checkpoint in {path.parent}")
        raise OpError(
            "model_missing",
            "The noise removal model is not installed. Run the setup update.",
            reason="noise_removal_missing",
        )
    slot = DENOISE[0]
    if slot is not None and slot.key == str(path) and slot.device == gpu:
        return slot
    unload(DENOISE)
    if gpu not in (*kit.GPUS, "mps") or (gpu in kit.GPUS and kit.gpu_device(_torch()) is None):
        raise OpError("no_vram", "the voice isolator needs a graphics card", reason="no_vram")
    from inworld.voice_isolation import VoiceIsolator

    t0 = time.time()

    def load(dev):
        return VoiceIsolator(str(path), device=dev, mode="offline")

    if gpu == "mps":
        try:
            model, device = load("mps"), "mps"
        except Exception as exc:  # torch raises several types for an operation MPS lacks
            log(f"the voice isolator does not run on MPS: {exc}")
            raise OpError("no_vram", "the voice isolator does not run on MPS", reason="no_vram") from exc
    else:
        # No room: the engine frees the other workers' models and asks again, else uses DPDFNet2.
        model, device = place(load, True, ASR, SEP, TRACKS, SPEAKERS, cpu=False)
        if model is None:
            raise _torch().OutOfMemoryError("no room on the graphics card for the voice isolator")
    collect()
    log(f"voice isolator loaded on {device} in {time.time() - t0:.1f}s")
    DENOISE[0] = Slot(str(path), model, device)
    return DENOISE[0]


def op_denoise(req):
    import numpy as np
    import soundfile as sf

    torch = _torch()
    y, sr = sf.read(req["audio"], dtype="float32", always_2d=True)
    y = y.mean(axis=1)
    check_cancel()
    slot = ensure_denoise(req.get("gpu"))
    t1 = time.time()
    try:
        with torch.inference_mode():
            pieces = {"chunk_seconds": DENOISE_CHUNK_S} if slot.obj.mode == "offline" else {}
            out = slot.obj.isolate(y, sr, **pieces)
    except torch.OutOfMemoryError:
        unload(DENOISE)
        raise
    out = out.float().cpu().numpy() if hasattr(out, "cpu") else np.asarray(out, dtype=np.float32)
    out = out.reshape(-1)[: len(y)]
    out = np.pad(out, (0, len(y) - len(out)))
    elapsed = time.time() - t1
    dest = Path(req["out"])
    part = dest.with_name(dest.name + ".part")
    kit.write_audio(sf, part, out, sr, format="WAV", subtype="FLOAT")
    part.replace(dest)
    mode = slot.obj.mode
    log(f"removed noise from {len(y) / sr:.1f}s of audio in {elapsed:.1f}s on {slot.device} ({mode})")
    return {"device": slot.device, "mode": mode, "seconds": round(len(y) / sr, 2), "elapsed_s": round(elapsed, 2)}


def op_status(_req):
    cur, peak = rss_gb()
    return {
        "asr": None if ASR[0] is None else {"model": ASR[0].key, "device": ASR[0].device, "half": ASR[0].half},
        "omniasr": None if OMNI[0] is None else {"device": OMNI[0].device},
        "sep": None if SEP[0] is None else {"device": SEP[0].device},
        "tracks": None if TRACKS[0] is None else {"device": TRACKS[0].device},
        "speakers": None if SPEAKERS[0] is None else {"device": SPEAKERS[0].device},
        "denoise": None if DENOISE[0] is None else {"device": DENOISE[0].device},
        "rss_gb": round(cur, 2),
        "peak_rss_gb": round(peak, 2),
        "free_gb": round(free_vram_gb(), 2),
    }


def op_release(_req):
    unload_all("released for the GPU")
    return {"free_gb": round(free_vram_gb(), 2)}


OPS = {
    "load_asr": op_load_asr,
    "transcribe": op_transcribe,
    "detect_language": op_detect_language,
    "separate_vocals": op_separate_vocals,
    "separate_tracks": op_separate_tracks,
    "separate_speakers": op_separate_speakers,
    "denoise": op_denoise,
    "status": op_status,
    "release_gpu": op_release,
    "unload": op_release,
    "release": op_release,
}


def on_idle_unload():
    if unload_all("idle"):
        return {"event": "unloaded", "reason": "idle"}
    return None


WORKER = kit.Worker("speech", INP, OUT, OPS, idle=[(UNLOAD_S, on_idle_unload), (EXIT_S, "exit")])
try:
    WORKER.run()
except BaseException as exc:
    WORKER.send({"event": "fatal", "error": f"{type(exc).__name__}: {exc}"})
    sys.stderr.flush()
    os._exit(1)
sys.stderr.flush()
os._exit(0)  # do not wait for CUDA teardown or the stdin reader thread
