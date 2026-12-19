# Building the desktop installers

One script per OS builds the Rust app (`crates/desktop/`) and packages it with
[cargo-packager](https://github.com/crabnebula-dev/cargo-packager) using `crates/desktop/Packager.toml`. Output goes to
`dist/` (git-ignored). Each script installs `cargo-packager` itself when it is missing.

| OS | Script | Output |
| --- | --- | --- |
| Linux | `./scripts/build/build-linux.sh` | `.AppImage` + `.deb` |
| macOS | `./scripts/build/build-mac.sh` (Apple Silicon; `--universal` adds Intel, which the engine cannot use) | `.app` + `.dmg` |
| Windows | `.\scripts\build\build-win.ps1` (`-Format msi` for an MSI) | setup `.exe` (Inno Setup, default) or `.msi` |

Run them from anywhere; they locate the repo from their own path. Pass `--help` (Linux/macOS) to see the options.
Installers are built on the OS they target (no cross-compiling).

## What goes into an installer

The release binary plus the runtime resources, staged by `scripts/build/stage_resources.py` into
`crates/desktop/target/bundle-resources/` (no `__pycache__`, venvs or data):

- `engine/src/` the Python engine
- `presets/` guided reading presets
- `tools/setup/` runtime setup (the app runs it on first launch)
- `setup.sh`, `setup.cmd`, `COMMERCIAL-LICENSE.md`, `DISCLAIMER.md`, `THIRD_PARTY_NOTICES.md` when present

The heavy parts (Python virtualenvs, model weights, several GB) are **not** bundled: first run
downloads them into the per-user data directory. The header of `crates/desktop/Packager.toml` documents where each
installer puts the resources and the lookup order the app uses to find them.

The icon set in `tools/release/icons/` is committed. To regenerate it:
`uv run --with pillow python tools/release/make_icons.py`.

## Prerequisites

Common to all systems: **Rust** (stable, via [rustup](https://rustup.rs)) and **[uv](https://docs.astral.sh/uv/)**
(runs the staging script). The first packaging run needs internet access (cargo-packager downloads its tools).

### Linux (Debian/Ubuntu names)

```sh
sudo apt install build-essential pkg-config libasound2-dev libxkbcommon-dev libwayland-dev libx11-dev \
    libxcursor-dev libxi-dev libxrandr-dev libvulkan-dev file
```

- `.deb` needs `dpkg-deb` (preinstalled on Debian/Ubuntu). On other distributions build only the AppImage:
  `./scripts/build/build-linux.sh --formats appimage`.
- The AppImage tools (linuxdeploy) are downloaded on first use and run with `APPIMAGE_EXTRACT_AND_RUN=1`, so FUSE
  is not required. The script sets `NO_STRIP=true` because linuxdeploy's bundled `strip` fails on current toolchains.
- To run the AppImage itself, the target machine needs a Vulkan-capable GPU driver (the UI renders through wgpu).

### macOS

- Xcode command line tools: `xcode-select --install`
- Rust via rustup (the script adds `aarch64-apple-darwin`, and `x86_64-apple-darwin` for `--universal`).
- Minimum supported macOS is 13.0. Apple Silicon is the supported target (GPU acceleration uses Metal/MPS).
- Unsigned by default. For a signed (and notarized) build export `APPLE_SIGNING_IDENTITY` plus the notarization
  variables listed in the header of `build-mac.sh`. An unsigned app copied from the `.dmg` needs
  `xattr -dr com.apple.quarantine "/Applications/Mimvox.app"` once.

### Windows

- Rust with the **MSVC** toolchain (`rustup default stable-x86_64-pc-windows-msvc`).
- Visual Studio Build Tools with the "Desktop development with C++" workload:
  `winget install Microsoft.VisualStudio.2022.BuildTools --override "--wait --passive --add Microsoft.VisualStudio.Workload.VCTools --includeRecommended"`
- `uv`: `powershell -ExecutionPolicy Bypass -c "irm https://astral.sh/uv/install.ps1 | iex"`
- If PowerShell blocks the script, run `Set-ExecutionPolicy -Scope Process -Bypass` once in that window.
- The setup `.exe` is built with Inno Setup by `scripts/build/inno.py`: a pinned, portable Inno Setup is downloaded
  once (checked against its SHA-256) into `crates\desktop\target\inno` (`$env:MIMVOX_INNO_CACHE` overrides). The
  wizard is dark in the app's palette, its pictures are drawn at build time from the app icon, and the uninstaller asks
  what to remove (the app, also the speech engine, or everything). The installer is per-user (no admin rights).
- The `.msi` (`-Format msi`) is made by cargo-packager with WiX (downloaded on first use); it is not shipped in releases.
- With `$env:CARGO_PACKAGER_SIGN_PRIVATE_KEY` (and `_PASSWORD`) set, the setup `.exe` gets the `.sig` the app's
  updater checks.

## The Mac App Store build

The store app carries everything the normal one downloads on first run, except model weights, and installs nothing.
Its steps, in order (each later one needs the ones before):

| Step | Script | Output |
| --- | --- | --- |
| ffmpeg without GPL parts | `./scripts/build/build-ffmpeg-lgpl.sh` | `dist/mas-tools/ffmpeg`, `ffprobe` |
| llama.cpp | `./scripts/build/build-llama.sh` | `dist/mas-tools/llama-server` |
| Python runtimes | `python3 scripts/build/stage_runtime.py`, then `uv run --group test pytest scripts/build/test_stage_runtime.py` | `dist/mas-runtime/` |
| The app | `./scripts/build/build-mas.sh [--identity development\|distribution] [--build N]` | `dist/mas/Mimvox.app`, and the `.pkg` to upload |

- The first three download pinned sources and packages (checked against their SHA-256 or the locks) and need
  Homebrew's `cmake meson ninja nasm pkg-config`.
- `development` signs with an Apple Development certificate: the app runs on this Mac only. `distribution` needs an
  Apple Distribution and a 3rd Party Mac Developer Installer certificate, and `MAS_PROFILE` set to the App Store
  provisioning profile. Its `--build` must be higher than the last build uploaded.
- After a change to a model in `tools/setup/setup.py`: `python3 scripts/build/weights_manifest.py` writes
  `crates/desktop/appstore/weights.json` again; `engine/tests/test_store_weights.py` fails until it has.
- `build-mas.sh` ends with `check-mas.sh`, which refuses an unsigned or non-arm64 file, a program with other
  entitlements than a sandboxed child's, a file for a macOS newer than 14, a quarantine mark, an installer, a GPL
  package, a path of the build Mac, and the private names Apple's scan refuses.

## The apt source

The `.deb` adds a package source, `/etc/apt/sources.list.d/mimvox.sources`, which reads the latest GitHub release:
`Packages` lists the `.deb`, and `InRelease` is signed with the key whose public half is
`scripts/build/deb/mimvox-apt.asc`. cargo-packager cannot add the source, so `scripts/build/deb/finish.sh` does it
afterwards.

- `apt-update` is the helper behind the app's **Update** button. It runs as root through `pkexec` without a
  password, takes only the words `download` and `install`, and can do nothing but update the Mimvox package.
- `new-key.sh` makes the key, once: the secret half goes to the `APT_SIGNING_KEY` secret and to a backup file. Until
  `mimvox-apt.asc` is committed, packages have no source and the app opens the download page as before. **A lost key
  means every user has to install the next `.deb` by hand.**
- `test.sh` tries updates in a container; CI runs it on Ubuntu and Debian.

## Releasing a new version

Bump `version` in `crates/desktop/Cargo.toml` **and** `crates/desktop/Packager.toml` (the scripts refuse to build when
they differ), then run the script on each OS.
