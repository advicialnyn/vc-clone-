# RunPod gives a worker its job only through its own Python package.
import subprocess

import runpod


def handler(job):
    code = subprocess.run(["mimvox-worker", job["input"]["work"]], check=False).returncode
    return {"exit": code, "refresh_worker": code not in (0, 1)}


runpod.serverless.start({"handler": handler})
