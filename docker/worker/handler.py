# RunPod gives a worker its job only through its own Python package.
import subprocess

import runpod


def handler(job):
    return {"exit": subprocess.run(["mimvox-worker", job["input"]["work"]], check=False).returncode}


runpod.serverless.start({"handler": handler})
