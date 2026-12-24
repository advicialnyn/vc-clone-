"""RVC worker, run in the Applio venv (a separate torch): imports nothing from ``mimvox_engine``.

    python -I rvc_worker.py --applio <dir>

Ops (wire format: ``worker_kit.py``):
  convert {"in","out","pth","index","idx","protect","f0","pitch"} -> {"elapsed":s}
          with "voice", a file of voicefile.py from another computer, in place of "pth" and "index"
  export  {"pth","index","out"}                                    -> {}: writes such a file
  release {}                                                       -> {}
  probe   {}                                                       -> {"device","problem"}
  ping    {}                                                       -> {}
"""

import argparse
import hashlib
import importlib.util
import os
import shutil
import sys
import time
from pathlib import Path


def _load(name):
    path = Path(__file__).absolute().parent / f"{name}.py"
    spec = importlib.util.spec_from_file_location(f"mimvox_{name}", path)
    mod = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(mod)
    return mod


kit, voicefile = _load("worker_kit"), _load("voicefile")
INP, OUT = kit.open_channels()  # before Applio's imports: they print a lot, also from C code

ap = argparse.ArgumentParser()
ap.add_argument("--applio", required=True)
args = ap.parse_args()

APPLIO = Path(args.applio).absolute()
os.chdir(APPLIO)
sys.path.insert(0, str(APPLIO))

import faiss  # noqa: E402
import torch  # noqa: E402
from rvc.infer.infer import VoiceConverter  # noqa: E402

# Applio re-reads the FAISS index from disk on every call; cache it (searching is read-only).
_orig_read_index = faiss.read_index
_index_cache = {}


def _cached_read_index(path, *a, **kw):
    if path == RECEIVED:
        return _received["index"]
    st = Path(path).stat()
    key = (Path(path).absolute(), st.st_mtime_ns, st.st_size)
    if key not in _index_cache:
        _index_cache.clear()
        _index_cache[key] = _orig_read_index(path, *a, **kw)
    return _index_cache[key]


faiss.read_index = _cached_read_index

# A voice from another computer never comes near a reader of pickles or FAISS files: both are built from its numbers.
RECEIVED = "rvc"  # Applio only looks whether the path of an index exists, and this folder of its own does
_received = {}
_orig_load_model = VoiceConverter.load_model


def _load_model(self, path):
    if not path.endswith(voicefile.SUFFIX):
        _orig_load_model(self, path)
        return
    parts, about = voicefile.read(Path(path))
    weight = {name: torch.from_numpy(x) for name, x in parts.items()}
    self.model_path, self.cpt = path, {**about, "config": list(about["config"]), "weight": weight}


VoiceConverter.load_model = _load_model


def _received_index(path):
    st = path.stat()
    key = (path, st.st_mtime_ns, st.st_size)
    if _received.get("key") != key:
        _received.clear()
        parts, about = voicefile.read(path, index=True)
        index = None
        if parts:
            vectors, centroids = parts[voicefile.VECTORS], parts.get(voicefile.CENTROIDS)
            index = flat = faiss.IndexFlatL2(vectors.shape[1])
            if centroids is not None:
                flat.add(centroids)
                index = faiss.IndexIVFFlat(flat, flat.d, len(centroids))
                index.train(centroids)
                index.nprobe, _received["centres"] = about.get("nprobe", 1), flat
            index.add(vectors)
        _received.update(key=key, index=index)
    return RECEIVED if _received["index"] is not None else ""


vc = VoiceConverter()
_real_cleanup = vc.cleanup_model
# convert_audio() unloads HuBERT and the voice model after every call; a persistent worker keeps them.
vc.cleanup_model = lambda: None

_safe_dir = APPLIO / "logs" / "_mimvox_index"


def safe_index(path):
    """Applio rewrites 'trained' to 'added' anywhere in the index path; sidestep that for odd data dirs."""
    if not path or "trained" not in path:
        return path
    _safe_dir.mkdir(parents=True, exist_ok=True)
    st = Path(path).stat()
    key = hashlib.sha1(f"{Path(path).absolute()}{st.st_mtime_ns}".encode(), usedforsecurity=False).hexdigest()[:16]
    dst = _safe_dir / (key + ".index")
    if not dst.exists():
        shutil.copyfile(path, dst)
    return str(dst)


def op_convert(req):
    t0 = time.time()
    kit.gpu_fence(start=True)  # Applio loads HuBERT and the voice model on the first conversion
    if voice := req.get("voice"):
        if not voice.endswith(voicefile.SUFFIX):
            raise kit.OpError("bad_request", "not a voice of another computer")
        model, index = voice, _received_index(Path(voice)) if float(req.get("idx", 1.0)) > 0 else ""
    else:
        _received.clear()
        model, index = req["pth"], req.get("index") or ""
        if index and not Path(index).is_file():
            index = ""
        index = safe_index(index)
    vc.convert_audio(
        audio_input_path=req["in"],
        audio_output_path=req["out"],
        model_path=model,
        index_path=index,
        index_rate=float(req.get("idx", 1.0)),
        protect=float(req.get("protect", 0.33)),
        f0_method=req.get("f0", "rmvpe"),
        pitch=int(req.get("pitch", 0)),
        export_format="WAV",
        embedder_model="contentvec",
        inference_engine="torch" if voice else None,  # ONNX would keep a copy of the voice on the disk
    )
    if not Path(req["out"]).exists():
        raise kit.OpError("internal", "no output produced")
    return {"elapsed": round(time.time() - t0, 3)}


def _index_parts(path):
    read = _orig_read_index(str(path))  # it owns what is below
    index = faiss.downcast_index(read)
    vectors = index.reconstruct_n(0, index.ntotal)
    if index.metric_type != faiss.METRIC_L2 or not isinstance(index, faiss.IndexFlat | faiss.IndexIVFFlat):
        raise kit.OpError("bad_request", f"an index of another kind: {type(index).__name__}")
    if isinstance(index, faiss.IndexFlat):
        return {voicefile.VECTORS: vectors}, 1
    return {
        voicefile.VECTORS: vectors,
        voicefile.CENTROIDS: index.quantizer.reconstruct_n(0, index.nlist),
    }, index.nprobe


def op_export(req):
    """Only what a conversion needs: not who made the voice, when, nor from what."""
    cpt = torch.load(req["pth"], map_location="cpu", weights_only=True)
    kinds = (torch.float16, torch.float32)
    weight = {
        name: (x if x.dtype in kinds else x.float()).contiguous().numpy()
        for name, x in cpt["weight"].items()
        if not name.startswith("enc_q.")  # only a training uses it
    }
    index = req.get("index") or ""
    index, nprobe = _index_parts(index) if Path(index).is_file() else ({}, 1)
    about = {
        "config": list(cpt["config"]),
        "f0": int(cpt.get("f0", 1)),
        "version": cpt.get("version", "v1"),
        "vocoder": cpt.get("vocoder", "HiFi-GAN"),
        "nprobe": nprobe,
    }
    voicefile.write(Path(req["out"]), weight, index, about)
    return {}


def op_probe(_req):
    """``problem`` is None, or why the Intel GPU cannot be trusted with RVC (see ``worker_kit.probe_device``)."""
    device = str(vc.config.device)
    return {"device": device, "problem": kit.probe_device(torch, device) if device.startswith("xpu") else None}


def op_release(_req):
    _real_cleanup()
    _received.clear()
    return {}


worker = kit.Worker(
    "rvc",
    INP,
    OUT,
    {"convert": op_convert, "export": op_export, "release": op_release, "probe": op_probe, "ping": lambda _req: {}},
    idle=[(kit.IDLE_EXIT_S, "exit")] if kit.IDLE_EXIT_S > 0 else [],
)
try:
    worker.run()
except BaseException as exc:
    worker.send({"event": "fatal", "error": f"{type(exc).__name__}: {exc}"})
    sys.stderr.flush()
    os._exit(1)
sys.stderr.flush()
os._exit(0)  # do not wait for CUDA teardown or the stdin reader thread
