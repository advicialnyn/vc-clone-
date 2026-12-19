"""The `sitecustomize.py` of the App Store build's Pythons. Lock names carry the app group, or the sandbox refuses them.
The sandbox also refuses a process the memory use of another one, so each tells its own to the engine's memguard.py."""

import multiprocessing.process
import os
from pathlib import Path

multiprocessing.process.current_process()._config["semprefix"] = "73L32W9C88.mv/mp"


def _tell(folder: Path) -> None:
    import ctypes
    import threading
    import time

    usage = ctypes.CDLL("/usr/lib/libproc.dylib").proc_pid_rusage
    info = (ctypes.c_uint64 * 32)()  # rusage_info_v0: phys_footprint is at index 9

    def run() -> None:
        with Path(folder, str(os.getpid())).open("wb", buffering=0) as out:
            while usage(os.getpid(), 0, info) == 0 and folder.is_dir():
                os.pwrite(out.fileno(), int(info[9]).to_bytes(8, "little"), 0)
                time.sleep(0.2)

    threading.Thread(target=run, name="footprint", daemon=True).start()


if os.environ.get("MIMVOX_FOOTPRINTS"):
    _tell(Path(os.environ["MIMVOX_FOOTPRINTS"]))
