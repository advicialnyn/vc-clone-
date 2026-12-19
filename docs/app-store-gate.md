# The engine in the App Store sandbox

Measured on 2026-12-17: Apple M5 Pro, macOS 27, the runtime of an installed Mimvox copied into a test app, signed with
an Apple Development certificate and the two entitlement files in `crates/desktop/appstore`. The app was started through
`open`, as Finder does. To repeat it: `crates/desktop/appstore/probe/run.sh`.

**Verdict so far:** nothing found stops the store version. Speech, dubbing, translation, voice conversion and training
run in the sandbox, as fast as outside it. The rows marked *open* are still to be done.

Layout A is enough: each Python stays a whole folder in `Contents/Resources/runtime/<name>/`. All 995 binaries are
signed and `codesign --verify --strict --deep` accepts the app.

| # | Check | Result |
|---|---|---|
| 1 | Python 3.14 and 3.12 start with `-I` | Pass |
| 2 | torch on the graphics processor | Pass, same numbers as the processor (difference below 0.00002) |
| 3 | librosa, numba's compiler | Pass, without the hardened runtime |
| 4 | torch, scikit-learn and faiss in one process | A k-means followed by a faiss search hangs, **also in the installed version outside the sandbox** (two copies of OpenMP). Training and conversion, which use both, pass |
| 5 | Locks and worker processes | Pass with a change: lock names start with the app group (`sitecustomize.py`). Without it: "Operation not permitted" |
| 6 | Training data loaded by worker processes | Refused: torch's shared memory names cannot carry the app group. Pass with a change: `num_workers=0` in Applio's `train.py` |
| 7 | `torch.distributed` on this computer | Pass |
| 8 | `llama-server` on 127.0.0.1 | Pass, with Metal |
| 9 | ffmpeg, with Apple's video encoder | Pass |
| 10 | Ending a group of child processes | Pass. **Asking macOS for the memory of a child, or for the list of children, is refused** (see below) |
| 11 | Speech and conversion | Pass: OmniVoice, HolosTTS, Chatterbox's converter, music removal, Whisper, a trained voice, VoxCPM2, ZONOS3-Mini and Chatterbox. *Open:* speech from dots.tts, which was not installed |
| 12 | Training, 12 short recordings, 2 epochs | Pass: 43 s in the sandbox, 61 s outside, about 6 s for the second epoch in both |
| 13 | A file from an open panel, read by the app and by a child | *Open* |
| 14 | Writing beside a file from a save panel | *Open* |
| 15 | Microphone | *Open* |
| | `altool --validate-app` | *Open:* needs the app record and the distribution certificates. Must pass before Task 7 |

OmniVoice, 12 sentences read back by Whisper: 4 of 141 words wrong in the sandbox, 6 of 141 outside.

On 19 December 2026 rows 10 to 12 were run again on the runtime and engine of the finished app (`probe/run.sh store`).

## Names that Apple may refuse

All binaries were searched for symbols that the macOS SDK does not declare, and for private names kept as text. This is
not Apple's own check, which may know more.

- torch looks up four private Launch Services names (`_LSApplicationCheckIn`, `_LSGetCurrentApplicationASN`,
  `_LSSetApplicationInformationItem`, `_LSSetApplicationLaunchServicesServerConnectionStatus`). They belong to libuv,
  which uses them to rename a process. Overwritten with names that do not exist, everything above still passes.
- Python's `urllib/parse.py`, and werkzeug in the training environment, contain `itms-services`, a text Apple has
  refused apps for. To be taken out when the runtimes are built.
- Nothing links a private framework.

## What later work has to take from this

1. `sitecustomize.py` with the lock names, `num_workers=0`, and the two texts above go into the runtime build.
2. `memguard.py` sees no memory use of the speech workers, so it would no longer stop them when the Mac runs out of
   memory. A process may ask for its own use: each Python tells it through `sandbox_sitecustomize.py`.
3. `libpython3.12.dylib` carries an absolute path as its name; the build has to set a relative one.
