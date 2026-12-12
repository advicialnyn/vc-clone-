"""Speech worker: Whisper, NLLB-200, Hybrid Demucs and Inworld Voice Isolator. Standalone: imports nothing from
``mimvox_engine``.

    python -I speech_worker.py --models-root <data>/runtime/models

Wire format: ``worker_kit.py``.

Ops (all params optional unless stated):
  load_asr    {"model":"turbo","allow_cuda":true}                              -> {"device","half","model","load_s"}
  transcribe  {"audio":"<.npy 16 kHz mono float32>"(required),"language":null|"uk","model":"turbo","allow_cuda":true}
              -> {"language","device","segments":[{start,end,text}]}
  detect_language {"audio":"<.npy 16 kHz mono float32>"(required),"windows":[[start_s,end_s],...],"model":"turbo",
                   "allow_cuda":true}
              -> {"device","windows":[{"start","end","probs":{"<code>":p}}]} (each window's 5 likeliest languages)
  translate   {"texts":[...](required),"src":"ukr_Cyrl"(required),"tgt":"eng_Latn","allow_cuda":true,"num_beams":4,
               "translator":null|"nllb-1.3b"|"nllb-600m","join":false,"gaps":[s],"glossary":true}
              -> {"texts":[...],"device","untranslated":[i],"translator","model","joined":[[i]],"elapsed_s",
                  "peak_vram_gb"}
  separate_vocals {"audio":"<.npy 44.1 kHz float32, mono (n,) or (channels, n)>"(required),"out":"<.npy to write>"
                   (required),"background_out":null|"<.npy>","allow_cuda":true}
                                                                               -> {"device","seconds","channels",
                                                                                   "elapsed_s","peak_vram_gb"}
                   (vocals in "out", drums + bass + other in "background_out", both shaped like "audio")
  denoise     {"audio":"<.wav>"(required),"out":"<.wav to write>"(required),"gpu":null|"cuda"|"xpu"|"mps"}
              -> {"device","mode","seconds","elapsed_s"}
                   ("out" holds "audio" without its background noise, mono, at the same rate and length)
  release_gpu / unload                                                         -> {"free_gb"}
  status                                                                       -> {"asr","mt","sep","translators",
                                                                                   "rss_gb","peak_rss_gb","free_gb"}
Progress replies: {"id":N,"progress":{"stage":"load_model|transcribe|detect_language|translate|separate","pct":0-100}}.
Events: {"event":"ready"}, {"event":"unloaded","reason":"idle"} (models dropped after UNLOAD_S idle),
{"event":"exit","reason":"idle"} (the process exits after EXIT_S idle).
"""

import argparse
import contextlib
import gc
import importlib.util
import os
import re
import sys
import time
import types
from pathlib import Path

HERE = Path(__file__).absolute().parent


def _load_kit():
    path = HERE / "worker_kit.py"
    spec = importlib.util.spec_from_file_location("mimvox_worker_kit", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


kit = _load_kit()
_wh_spec = importlib.util.spec_from_file_location("mimvox_whisper_half", HERE / "whisper_half.py")
whisper_half = importlib.util.module_from_spec(_wh_spec)
_wh_spec.loader.exec_module(whisper_half)
INP, OUT = kit.open_channels()  # protocol on private descriptors; library prints go to stderr

ap = argparse.ArgumentParser()
ap.add_argument("--models-root", required=True)
args = ap.parse_args()

UNLOAD_S = float(os.environ.get("MIMVOX_SPEECH_UNLOAD_S", "180"))
EXIT_S = float(os.environ.get("MIMVOX_SPEECH_EXIT_S", "600"))
# NLLB-200 translators, best first. The 1.3B runs on the GPU only while the 600M is there to fall back to (on a CPU it
# is about 3x slower, with 2x the RAM).
MT_MODELS = {"nllb-1.3b": ("nllb-200-distilled-1.3B",), "nllb-600m": ("nllb-200-distilled-600M",)}
MT_FILES = ("config.json", "sentencepiece.bpe.model", "tokenizer_config.json")
GLOSSARY_DIR = HERE / "glossary"
WHISPER_DIR = Path(args.models_root) / "whisper"
# torchaudio's HDEMUCS_HIGH_MUSDB_PLUS weights: setup downloads them, never fetched from here.
SEP_PATH = Path(args.models_root) / "demucs" / "hdemucs_high_trained.pt"
SEP_SOURCES = ("drums", "bass", "other", "vocals")
SEP_SR = 44100
SEP_SEGMENT_S = 10.0
SEP_OVERLAP = 0.25
# Inworld Voice Isolator: setup downloads the offline checkpoint on a GPU and the realtime one on a CPU.
DENOISE_DIR = Path(args.models_root) / "voice-isolator"
DENOISE_FILES = (("denoiser.safetensors", "offline"), ("denoiser_realtime.safetensors", "streaming"))
# The offline model's default 8 s pieces peaked at 6.4 GB VRAM (7.3 GB RAM on a CPU); 2 s pieces at 1.8 GB (2.5 GB),
# as fast and the same to the ear.
DENOISE_CHUNK_S = 2.0
SPLIT_OVER_CHARS = 160  # NLLB drops content of long inputs
MERGE_MIN_CHARS = 50
JOIN_MAX_TEXTS = 4
JOIN_MAX_CHARS = 320
JOIN_MAX_GAP_S = 2.5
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
            return api.mem_get_info()[0] / 2**30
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
MT = [None]
SEP = [None]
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
    had = any(slot[0] is not None for slot in (ASR, MT, SEP, DENOISE))
    unload(ASR)
    unload(MT)
    unload(SEP)
    unload(DENOISE)
    collect()
    if had:
        log(f"models unloaded ({reason or 'requested'}); {free_vram_gb():.1f} GB VRAM free")
    return had


def place(load, allow_cuda, *others, cpu=True):
    """``load(device)`` on the GPU; when the card is out of memory the other models on it leave one by one and it is
    tried again, then on the processor (``cpu=False``: None instead). Returns ``(what load returned, device)``."""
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
        log("the graphics card has no room for it" + (": using the CPU" if cpu else ""))
    if not cpu:
        return None, None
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
    torch = _torch()
    import whisper

    _patch_whisper(whisper)
    Bar.stage = "load_model"
    WHISPER_DIR.mkdir(parents=True, exist_ok=True)
    progress("load_model", 0)
    t0 = time.time()

    def load(dev):
        if dev in kit.GPUS and not _half_broken[0]:
            try:
                return _load_whisper_half(whisper, name, dev), True
            except Exception as exc:
                if kit.is_vram_error(exc):
                    raise
                log(f"fp16 loader failed ({type(exc).__name__}: {exc}); using the stock loader")
                _half_broken[0] = True
                collect()
        if dev in kit.GPUS:
            with torch.device(dev):
                return whisper.load_model(name, device=dev, download_root=WHISPER_DIR), False
        return whisper.load_model(name, device="cpu", download_root=WHISPER_DIR), False

    (model, half), device = place(load, allow_cuda, MT, SEP)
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


def op_transcribe(req):
    import numpy as np
    import whisper

    audio = np.load(req["audio"])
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


def _transformers_major():
    import transformers

    try:
        return int(transformers.__version__.split(".")[0])
    except ValueError:
        return 4


def mt_folder(name):
    return Path(args.models_root) / MT_MODELS[name][0]


def mt_installed(name):
    folder = mt_folder(name)
    return all((folder / n).is_file() for n in MT_FILES) and any(
        (folder / n).is_file() for n in ("model.safetensors", "pytorch_model.bin")
    )


def mt_candidates(want):
    if want not in (None, "", *MT_MODELS):
        raise OpError("bad_request", f"unknown translator {want!r} (one of {', '.join(MT_MODELS)})")
    order = list(MT_MODELS)
    if want:
        order.remove(want)
        order.insert(0, want)
    have = [n for n in order if mt_installed(n)]
    if not have:
        log(f"no translation model in {mt_folder('nllb-600m')}")
        raise OpError(
            "model_missing",
            "The translation model is not installed. Install Translation in Settings > Modules.",
            reason="translation_missing",
        )
    return have


def ensure_mt(want, allow_cuda, force_cpu=False):
    """The 1.3B falls back to the 600M when it does not fit in the free VRAM; the last one installed runs anywhere."""
    torch = _torch()
    have = mt_candidates(want)
    gpu = bool(allow_cuda) and not force_cpu and kit.accel(torch) is not None
    slot = MT[0]
    if (
        slot is not None
        and not (force_cpu and slot.device in kit.GPUS)
        and (slot.key == have[0] or (not gpu and slot.key == "nllb-600m" and "nllb-600m" in have))
    ):
        return slot
    unload(MT)
    from transformers import AutoModelForSeq2SeqLM, AutoTokenizer

    progress("translate", 0)
    t0 = time.time()

    def loader(folder, tok):
        def load(dev):
            kw = {"local_files_only": True, "low_cpu_mem_usage": True}
            kw["dtype" if _transformers_major() >= 5 else "torch_dtype"] = (
                torch.float16 if dev in kit.GPUS else torch.float32
            )
            return AutoModelForSeq2SeqLM.from_pretrained(folder, **kw).to(dev).eval()

        return load

    model = None
    for k, name in enumerate(have):
        folder = mt_folder(name)
        tok = AutoTokenizer.from_pretrained(folder, local_files_only=True)
        anywhere = name != "nllb-1.3b" or k == len(have) - 1
        model, device = place(loader(folder, tok), gpu, ASR, SEP, cpu=anywhere)
        if model is not None:
            break
    collect()
    log(f"{MT_MODELS[name][0]} loaded on {device} in {time.time() - t0:.1f}s; {free_vram_gb():.1f} GB VRAM free")
    MT[0] = Slot(name, model, device, aux=tok)
    return MT[0]


_SENT = re.compile(r"(?<=[.!?…])\s+")
_SENT_END = re.compile(r"[.!?…。！？؟।]['\"»”’)\]]*$")
_CUT_STRONG = set(".!?…。！？;；")
_CUT_WEAK = set(",:，、：—–-)»”\"'")
# Thai, Lao, Tibetan, Myanmar, Khmer, Chinese, Japanese: no spaces between words.
_NO_SPACES = re.compile("[\u0e00-\u0fff\u1000-\u109f\u1780-\u17ff\u2e80-\u9fff\uf900-\ufaff]")


def _clean(text):
    return re.sub(r"\s+", " ", str(text)).strip()


def split_pieces(text):
    text = _clean(text)
    if len(text) <= SPLIT_OVER_CHARS:
        return [text]
    out, buf = [], ""
    for sent in _SENT.split(text):
        buf = f"{buf} {sent}".strip()
        if len(buf) >= MERGE_MIN_CHARS:
            out.append(buf)
            buf = ""
    if buf:
        if out and len(buf) < 20:
            out[-1] = f"{out[-1]} {buf}"
        else:
            out.append(buf)
    return out or [text]


def join_groups(texts, gaps=None):
    """Indices of consecutive texts that form one sentence; ``gaps[i]`` is the silence in seconds after text i."""
    clean = [_clean(t) for t in texts]
    groups, cur, size = [], [], 0
    for i, t in enumerate(clean):
        cur.append(i)
        size += len(t)
        nxt = clean[i + 1] if i + 1 < len(clean) else ""
        try:
            gap = float(gaps[i]) if gaps is not None and i < len(gaps) else 0.0
        except (TypeError, ValueError):
            gap = 0.0
        if (
            not t
            or not nxt
            or _SENT_END.search(t)
            or len(cur) >= JOIN_MAX_TEXTS
            or size + 1 + len(nxt) > JOIN_MAX_CHARS
            or gap >= JOIN_MAX_GAP_S
        ):
            groups.append(cur)
            cur, size = [], 0
    if cur:
        groups.append(cur)
    return groups


def split_translation(text, weights):
    """``text`` cut into parts whose lengths follow ``weights``, at punctuation or word boundaries; None when it has
    too few words."""
    text = _clean(text)
    k = len(weights)
    if k == 1:
        return [text] if text else None
    if " " in text:
        cands = [m.end() for m in re.finditer(r" ", text)]
    elif _NO_SPACES.search(text):
        cands = list(range(1, len(text)))
    else:
        return None
    if len(cands) < k - 1:
        return None
    total = float(sum(max(w, 1) for w in weights))
    length = float(len(text))
    cuts, acc, lo = [], 0.0, 0
    for j in range(k - 1):
        acc += max(weights[j], 1)
        ideal = length * acc / total
        best = None
        for ci in range(lo, len(cands) - (k - 2 - j)):
            pos = cands[ci]
            word = text[:pos].rstrip().rsplit(" ", 1)[-1]
            score = abs(pos - ideal) / length
            if word[-1:] in _CUT_STRONG:
                score -= 0.15
            elif word[-1:] in _CUT_WEAK:
                score -= 0.10
            elif word.isalpha() and len(word) <= 3:
                score += 0.20
            if best is None or score < best[0]:
                best = (score, ci)
        cuts.append(cands[best[1]])
        lo = best[1] + 1
    parts = [text[a:b].strip() for a, b in zip([0, *cuts], [*cuts, len(text)])]
    return parts if all(parts) else None


_GLOSSARIES = {}


def glossary(src):
    """``glossary/<src>.json``: ``{"replace": [[regex, text], ...]}``, applied in order, case-insensitive."""
    if src not in _GLOSSARIES:
        rules = []
        path = GLOSSARY_DIR / f"{src}.json"
        if path.is_file():
            import json

            try:
                with path.open(encoding="utf-8") as fh:
                    rules = [(re.compile(p, re.IGNORECASE), r) for p, r in json.load(fh).get("replace", [])]
            except (OSError, ValueError, re.error) as exc:
                log(f"glossary {path} not used: {exc}")
                rules = []
        _GLOSSARIES[src] = rules
    return _GLOSSARIES[src]


def apply_glossary(text, rules):
    for pat, rep in rules:
        text = pat.sub(lambda m, rep=rep: _keep_case(m.group(0), m.expand(rep)), text)
    return text


def _keep_case(found, rep):
    return rep[:1].upper() + rep[1:] if found[:1].isupper() and rep[:1].islower() else rep


def _translate_batch(slot, batch, src, bos, beams):
    torch = _torch()
    tok, model = slot.aux, slot.obj
    tok.src_lang = src
    enc = tok(batch, return_tensors="pt", padding=True, truncation=True, max_length=400).to(slot.device)
    n_in = int(enc["input_ids"].shape[1])
    with torch.inference_mode():
        gen = model.generate(
            **enc, forced_bos_token_id=bos, num_beams=beams, do_sample=False, max_new_tokens=min(400, 2 * n_in + 16)
        )
    return [t.strip() for t in tok.batch_decode(gen, skip_special_tokens=True)]


def _translate_all(slot, pieces, src, tgt, beams):
    bos = slot.aux.convert_tokens_to_ids(tgt)
    if bos is None or bos == slot.aux.unk_token_id:
        raise OpError("bad_request", f"unknown target language code {tgt!r}")
    order = sorted(range(len(pieces)), key=lambda i: len(pieces[i]))
    size = 8 if slot.device in kit.GPUS else 4
    result = [""] * len(pieces)
    done = 0
    k = 0
    while k < len(order):
        check_cancel()
        idx = order[k : k + size]
        try:
            outs = _translate_batch(slot, [pieces[i] for i in idx], src, bos, beams)
        except _torch().OutOfMemoryError:
            if size == 1:
                raise
            collect()
            size = max(1, size // 2)
            continue
        for i, t in zip(idx, outs):
            result[i] = t
        k += len(idx)
        done += len(idx)
        progress("translate", 100.0 * done / len(order))
    return result


def _translate_texts(slot, texts, src, tgt, beams, rules):
    owners, pieces = [], []
    for i, t in enumerate(texts):
        for p in split_pieces(apply_glossary(_clean(t), rules)):
            if p:
                owners.append(i)
                pieces.append(p)
    out = _translate_all(slot, pieces, src, tgt, beams) if pieces else []
    joined = [[] for _ in texts]
    for o, t in zip(owners, out):
        if t:
            joined[o].append(t)
    return [" ".join(parts).strip() for parts in joined]


def op_translate(req):
    torch = _torch()
    texts = [str(t) for t in req["texts"]]
    src, tgt = req["src"], req.get("tgt", "eng_Latn")
    beams = int(req.get("num_beams", 4))
    allow = req.get("allow_cuda", True)
    rules = glossary(src) if req.get("glossary", True) else []
    groups = join_groups(texts, req.get("gaps")) if req.get("join", False) else [[i] for i in range(len(texts))]
    units = [" ".join(_clean(texts[i]) for i in g) for g in groups]
    force_cpu = False
    for attempt in (1, 2):
        slot = ensure_mt(req.get("translator"), allow, force_cpu)
        progress("translate", 0)
        if slot.device in kit.GPUS:
            kit.accel(torch).reset_peak_memory_stats()
        t1 = time.time()
        try:
            out = _translate_texts(slot, units, src, tgt, beams, rules)
            result = [""] * len(texts)
            alone = []
            for g, unit in zip(groups, out):
                parts = split_translation(unit, [len(_clean(texts[i])) for i in g]) if len(g) > 1 else [unit]
                if parts is None:
                    alone.extend(g)
                    continue
                for i, part in zip(g, parts):
                    result[i] = part
            if alone:
                for i, t in zip(alone, _translate_texts(slot, [texts[i] for i in alone], src, tgt, beams, rules)):
                    result[i] = t
            break
        except torch.OutOfMemoryError:
            if attempt == 2:
                raise
            log("out of VRAM while translating: retrying on the CPU")
            unload(MT)
            force_cpu = True
    elapsed = time.time() - t1
    peak = kit.accel(torch).max_memory_allocated() / 2**30 if slot.device in kit.GPUS else 0.0
    joined = [g for g in groups if len(g) > 1 and not set(g) & set(alone)]
    log(
        f"{slot.key} translated {len(texts)} text(s) as {len(groups)} unit(s) on {slot.device} in {elapsed:.1f}s"
        + (f" (peak {peak:.2f} GB VRAM)" if peak else "")
    )
    untranslated = []
    for i, t in enumerate(result):
        if not t and texts[i].strip():
            untranslated.append(i)
            result[i] = _clean(texts[i])  # never drop a segment: keep the source text
    return {
        "texts": result,
        "device": slot.device,
        "untranslated": untranslated,
        "translator": slot.key,
        "model": MT_MODELS[slot.key][0],
        "joined": joined,
        "elapsed_s": round(elapsed, 2),
        "peak_vram_gb": round(peak, 2),
    }


def ensure_sep(allow_cuda, force_cpu=False):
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
    torch = _torch()
    from torchaudio.models import hdemucs_high

    progress("load_model", 0)
    t0 = time.time()
    with SEP_PATH.open("rb") as fh:
        state = torch.load(fh, map_location="cpu", weights_only=True)
    model = hdemucs_high(sources=list(SEP_SOURCES))
    model.load_state_dict(state)
    del state
    model, device = place(lambda dev: model.to(dev).eval(), allow_cuda and not force_cpu, ASR, MT)
    collect()
    log(f"hdemucs_high loaded on {device} in {time.time() - t0:.1f}s; {free_vram_gb():.1f} GB VRAM free")
    progress("load_model", 100)
    SEP[0] = Slot("hdemucs", model, device)
    return SEP[0]


def _separate(slot, mix, vocals_out, rest_out=None):
    """Writes into zero-filled memory-mapped arrays, so a long file need not fit in RAM. The model takes stereo: a mono
    signal is fed on both channels and the two outputs are averaged."""
    import math

    import numpy as np

    torch = _torch()
    model, dev = slot.obj, slot.device
    vi = SEP_SOURCES.index("vocals")
    others = [i for i in range(len(SEP_SOURCES)) if i != vi]
    chans, n = int(mix.shape[0]), int(mix.shape[1])
    mean, std = 0.0, 0.0
    step = SEP_SR * 60  # a memory-mapped input stays on disk
    total_sq = 0.0
    for a in range(0, n, step):
        ref = np.asarray(mix[:, a : a + step], dtype=np.float64).mean(0)
        mean += float(ref.sum())
        total_sq += float((ref**2).sum())
    mean /= max(n, 1)
    std = math.sqrt(max(total_sq / max(n, 1) - mean**2, 0.0))
    std = std if std > 1e-8 else 1.0
    seg = int(SEP_SEGMENT_S * SEP_SR)
    stride = max(int(seg * (1.0 - SEP_OVERLAP)), 1)
    half = seg // 2
    weight = np.concatenate([np.arange(1, half + 1), np.arange(seg - half, 0, -1)]).astype(np.float32)
    weight /= weight.max()
    starts = [i * stride for i in range(max(math.ceil((n - seg) / stride), 0) + 1)]
    total = np.zeros(n, dtype=np.float32)
    progress("separate", 0)
    with torch.inference_mode():
        for i, s in enumerate(starts):
            check_cancel()
            piece = (np.asarray(mix[:, s : s + seg], dtype=np.float32) - mean) / std
            length = int(piece.shape[1])
            x = torch.from_numpy(np.ascontiguousarray(piece))
            if length < seg:
                x = torch.nn.functional.pad(x, (0, seg - length))
            x = x.expand(2, seg) if chans == 1 else x
            out = model(x.to(dev).view(1, 2, seg).contiguous())[0]  # (sources, 2, seg)
            voc = out[vi]
            rest = out[others].sum(0) if rest_out is not None else None
            if chans == 1:
                voc = voc.mean(0, keepdim=True)
                rest = rest.mean(0, keepdim=True) if rest is not None else None
            w = weight[:length]
            vocals_out[:, s : s + length] += voc[:, :length].float().cpu().numpy() * (w * std)
            if rest is not None:
                rest_out[:, s : s + length] += rest[:, :length].float().cpu().numpy() * (w * std)
            total[s : s + length] += w
            del x, out, voc, rest
            progress("separate", 100.0 * (i + 1) / len(starts))
    np.maximum(total, 1e-8, out=total)
    for a in range(0, n, step):
        vocals_out[:, a : a + step] /= total[a : a + step]
        if rest_out is not None:
            rest_out[:, a : a + step] /= total[a : a + step]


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
        slot = ensure_sep(allow, force_cpu)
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
            if attempt == 2 or slot.device not in kit.GPUS or not isinstance(exc, torch.OutOfMemoryError):
                raise
            log("out of VRAM while separating: retrying on the CPU")
            unload(SEP)
            force_cpu = True
    elapsed = time.time() - t1
    peak = kit.accel(torch).max_memory_allocated() / 2**30 if slot.device in kit.GPUS else 0.0
    for tmp, dest in zip(_release_outs(outs), dests):
        Path(tmp).replace(dest)
    seconds = mix.shape[1] / SEP_SR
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


def ensure_denoise(gpu):
    found = [(DENOISE_DIR / name, mode) for name, mode in DENOISE_FILES if (DENOISE_DIR / name).is_file()]
    if not found:
        log(f"no checkpoint in {DENOISE_DIR}")
        raise OpError(
            "model_missing",
            "The noise removal model is not installed. Run the setup update.",
            reason="noise_removal_missing",
        )
    path, mode = found[0]
    want = gpu or "cpu"
    slot = DENOISE[0]
    if slot is not None and slot.key == str(path) and (slot.device == want or want != "cpu"):
        return slot
    unload(DENOISE)
    from inworld.voice_isolation import VoiceIsolator

    t0 = time.time()

    def load(dev):
        return VoiceIsolator(str(path), device=dev, mode=mode)

    if want == "mps":
        try:
            model, device = load("mps"), "mps"
        except Exception as exc:  # torch raises several types for an operation MPS lacks
            log(f"the voice isolator does not run on MPS ({exc}): using the CPU")
            model, device = load("cpu"), "cpu"
    elif want in kit.GPUS and kit.gpu_device(_torch()) is None:
        log("this torch sees no graphics card: the voice isolator runs on the CPU")
        model, device = load("cpu"), "cpu"
    elif want in kit.GPUS:
        # No room: the engine frees the other workers' models and asks again, else asks for the CPU.
        model, device = place(load, True, ASR, MT, SEP, cpu=False)
        if model is None:
            raise _torch().OutOfMemoryError("no room on the graphics card for the voice isolator")
    else:
        model, device = load("cpu"), "cpu"
    collect()
    log(f"voice isolator ({mode}) loaded on {device} in {time.time() - t0:.1f}s")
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
        "mt": None if MT[0] is None else {"translator": MT[0].key, "device": MT[0].device},
        "translators": [n for n in MT_MODELS if mt_installed(n)],
        "sep": None if SEP[0] is None else {"device": SEP[0].device},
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
    "translate": op_translate,
    "separate_vocals": op_separate_vocals,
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
