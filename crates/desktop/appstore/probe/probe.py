"""Checks of what the bundled Python may do in the App Store sandbox: ``probe.py <row>...``."""

import concurrent.futures
import ctypes
import multiprocessing
import os
import signal
import subprocess
import sys
import tempfile
import time
import traceback
from pathlib import Path

RES = Path(os.environ["PROBE_RESOURCES"])
GROUP = "73L32W9C88.mv/mp"


def square(x):
    return x * x


def start():
    return f"{sys.version.split()[0]} isolated={sys.flags.isolated} home={Path.home()} tmp={tempfile.gettempdir()}"


def mps():
    import torch

    assert torch.backends.mps.is_available(), "no MPS"
    a, b = torch.randn(64, 64), torch.randn(64, 64)
    x, w = torch.randn(1, 4, 64, 64), torch.randn(8, 4, 3, 3)
    conv = torch.nn.functional.conv2d
    d1 = ((a @ b) - (a.to("mps") @ b.to("mps")).cpu()).abs().max().item()
    d2 = (conv(x, w) - conv(x.to("mps"), w.to("mps")).cpu()).abs().max().item()
    assert max(d1, d2) < 1e-3, (d1, d2)
    return f"torch {torch.__version__}, largest difference {max(d1, d2):.1e}"


def numba():
    import librosa
    import numpy as np
    from numba import njit

    total = njit(lambda n: sum(range(n)))(10)
    y = librosa.resample(np.random.default_rng(0).random(48000).astype("float32"), orig_sr=48000, target_sr=16000)
    librosa.yin(y, fmin=60, fmax=400, sr=16000)
    return f"jit {total}, resampled to {len(y)}"


def together():
    import sklearn.cluster
    import torch

    try:
        import faiss
    except ImportError:
        faiss = None
    import numpy as np

    data = np.random.default_rng(0).random((500, 16)).astype("float32")
    sklearn.cluster.KMeans(4, n_init=1).fit(data)
    (torch.rand(800, 800) @ torch.rand(800, 800)).sum()
    if faiss:
        index = faiss.IndexFlatL2(16)
        index.add(data)
        index.search(data[:5], 3)
    return f"torch, sklearn, faiss={'yes' if faiss else 'not in this Python'}"


def locks_plain():
    multiprocessing.Lock()
    return "a lock with Python's own name"


def locks_group():
    multiprocessing.current_process()._config["semprefix"] = GROUP
    multiprocessing.Lock()
    return "a lock in the app group"


def pool():
    multiprocessing.current_process()._config["semprefix"] = GROUP
    ctx = multiprocessing.get_context("spawn")
    with concurrent.futures.ProcessPoolExecutor(2, mp_context=ctx) as ex:
        return f"spawned workers: {list(ex.map(square, range(4)))}"


def loader(workers):
    import torch

    multiprocessing.current_process()._config["semprefix"] = GROUP
    data = torch.utils.data.TensorDataset(torch.rand(32, 8))
    kw = {"num_workers": workers, "persistent_workers": True, "multiprocessing_context": "spawn"} if workers else {}
    n = sum(len(b[0]) for b in torch.utils.data.DataLoader(data, batch_size=8, **kw))
    return f"{n} items with {workers} workers, sharing by {torch.multiprocessing.get_sharing_strategy()}"


def loader2():
    return loader(2)


def loader0():
    return loader(0)


def gloo():
    import torch
    import torch.distributed as dist

    os.environ.update(MASTER_ADDR="127.0.0.1", MASTER_PORT="29511")
    dist.init_process_group("gloo", init_method="env://", world_size=1, rank=0)
    x = torch.ones(1)
    dist.all_reduce(x)
    dist.destroy_process_group()
    return "one process"


def ffmpeg():
    exe = RES / "runtime/ffmpeg/ffmpeg"
    out = Path(tempfile.gettempdir())
    for name, codec in (("a.mp4", "h264_videotoolbox"), ("b.mp3", "libmp3lame")):
        video = ["-f", "lavfi", "-i", "testsrc=d=1:s=640x360"] if name == "a.mp4" else []
        flag = "-c:v" if video else "-c:a"
        cmd = [exe, "-v", "error", "-y", *video, "-f", "lavfi", "-i", "sine=d=1", flag, codec, "-shortest", out / name]
        subprocess.run(cmd, check=True, stdin=subprocess.DEVNULL)
        subprocess.run([exe, "-v", "error", "-i", out / name, "-f", "null", "-"], check=True, stdin=subprocess.DEVNULL)
    return "encoded and decoded H.264 (VideoToolbox) and MP3"


def processes():
    child = subprocess.Popen([sys.executable, "-I", "-c", "import time; time.sleep(60)"], start_new_session=True)
    time.sleep(0.5)
    os.killpg(child.pid, signal.SIGTERM)
    code = child.wait(10)
    assert code == -signal.SIGTERM, code
    return "a child in a session of its own ends with killpg"


def memory():
    """What memguard.py asks macOS for."""
    proc, libc = ctypes.CDLL("/usr/lib/libproc.dylib", use_errno=True), ctypes.CDLL(None, use_errno=True)
    child = subprocess.Popen([sys.executable, "-I", "-c", "import time; time.sleep(60)"])
    info, pids = (ctypes.c_uint64 * 32)(), (ctypes.c_int * 256)()

    def rusage(pid):
        code = proc.proc_pid_rusage(pid, 0, info)
        return f"{info[9] >> 20} MB" if code == 0 else f"refused ({os.strerror(ctypes.get_errno())})"

    def sysctl(name):
        value, size = ctypes.c_int(), ctypes.c_size_t(4)
        code = libc.sysctlbyname(name, ctypes.byref(value), ctypes.byref(size), None, 0)
        return value.value if code == 0 else f"refused ({os.strerror(ctypes.get_errno())})"

    try:
        own, other = rusage(os.getpid()), rusage(child.pid)
        listed = proc.proc_listchildpids(os.getpid(), pids, ctypes.sizeof(pids))
        stats, count = (ctypes.c_uint64 * 40)(), ctypes.c_uint32(80)
        swap = libc.host_statistics64(libc.mach_host_self(), 4, ctypes.byref(stats), ctypes.byref(count))
        pressure = [sysctl(b"kern.memorystatus_vm_pressure_level"), sysctl(b"kern.memorystatus_level")]
        return f"own={own} child={other} list={listed} pressure={pressure} swap statistics={swap}"
    finally:
        child.kill()
        child.wait()


def llama():
    import json
    import urllib.request

    root = RES / "runtime"
    model = next((root / "models/hy-mt3").glob("*.gguf"))
    server = subprocess.Popen(
        [
            root / "llama/llama-server",
            "-m",
            model,
            "--host",
            "127.0.0.1",
            "--port",
            "29512",
            "-ngl",
            "99",
            "-c",
            "2048",
        ],
        stderr=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stdin=subprocess.DEVNULL,
        text=True,
    )
    tail, metal = [], False
    try:
        for line in server.stderr:
            tail.append(line.rstrip())
            metal = metal or "metal" in line.lower()
            if "listening on" in line:
                break
        else:
            raise RuntimeError("\n".join(tail[-12:]))
        ask = {"messages": [{"role": "user", "content": "Translate into German: Good morning."}], "max_tokens": 30}
        url = "http://127.0.0.1:29512/v1/chat/completions"
        req = urllib.request.Request(url, json.dumps(ask).encode(), {"Content-Type": "application/json"})
        # stderr is no longer read here, so a later flood of log lines would block the server.
        with urllib.request.urlopen(req, timeout=120) as res:
            return f"metal={metal}: {json.load(res)['choices'][0]['message']['content']!r}"
    finally:
        server.kill()


def main():
    failed = False
    for row in sys.argv[1:]:
        began = time.monotonic()
        try:
            print(f"PASS {row}: {globals()[row]()} ({time.monotonic() - began:.1f} s)", flush=True)
        except BaseException:
            failed = True
            print(f"FAIL {row}:\n{traceback.format_exc()}", flush=True)
    sys.exit(failed)


if __name__ == "__main__":
    main()
