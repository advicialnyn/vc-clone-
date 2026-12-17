# Vendored Python code

## applio

The part of [Applio](https://github.com/IAHispano/Applio) (MIT, see `applio/LICENSE`) that trains RVC voices and converts
with them, at commit `6d5d9511b7e719b1f613362bc767e841ad72fa72`. Setup copies it to `<runtime>/applio`, where its
environment and models also are.

Left out: the web interface (`app.py`, `tabs`, the rest of `assets`), live conversion (`rvc/realtime`, except
`onnx_decoder.py`), its text to speech, the installers, and the reference recordings Mimvox does not use.

Our changes to it:

- **Intel GPUs (XPU).** Applio picks CUDA, MPS or the CPU itself. `xpu_available` in `rvc/configs/config.py` adds XPU,
  and extraction, training and conversion use it. `MIMVOX_RVC_DEVICE=cpu` keeps them on the CPU.
- **`channels_last_input` in `rvc/train/train.py`.** On XPU the discriminator's 2D convolutions run in the channels-last
  memory layout: in the default one oneDNN fails on the backward pass with "could not create a primitive".

To take a newer commit, copy the same files from it, make these changes again, and set `APPLIO_COMMIT` in
`tools/setup/setup.py`.
