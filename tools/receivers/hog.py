"""Another program on the graphics card: takes its memory but `--leave-gb`, or keeps it `--busy`, until killed."""

from __future__ import annotations

import argparse
import time

import torch

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument("--leave-gb", type=float)
parser.add_argument("--busy", action="store_true")
args = parser.parse_args()
held = []
if args.leave_gb is not None:
    while (torch.cuda.mem_get_info()[0] / 2**30) > args.leave_gb + 0.25:
        held.append(torch.zeros(2**28, dtype=torch.uint8, device="cuda"))
print("ready", flush=True)
if args.busy:
    a = torch.randn(6000, 6000, device="cuda")
    while True:
        a = a @ a
        a /= a.abs().max()
while True:
    time.sleep(1)
