#!/usr/bin/env bash
# Build the Mimvox desktop installers on Linux: an AppImage and a .deb.
# Run it from anywhere:  ./scripts/build/build-linux.sh
#
#   --formats appimage,deb   which installers to build (default: both; comma separated)
#   --skip-compile           reuse target/release (only re-stage resources and re-package)
#
# Output: dist/mimvox_<version>_<amd64 or arm64>.deb and dist/*.AppImage.
# Env: CARGO_PACKAGER_VERSION, CARGO_BUILD_JOBS (default 6), CARGO_TARGET_DIR.
set -euo pipefail

PACKAGER_VERSION="${CARGO_PACKAGER_VERSION:-0.11.8}"
BIN_NAME="mimvox"
SERVER_BIN="mimvox-server"
MCP_BIN="mimvox-mcp"
# a full Rust + wgpu build is memory hungry
JOBS="${CARGO_BUILD_JOBS:-6}"
export CARGO_BUILD_JOBS="$JOBS"
LOCK=()
if command -v flock >/dev/null 2>&1; then LOCK=(flock /tmp/mimvox-cargo.lock); fi

SELF="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)/$(basename "${BASH_SOURCE[0]}")"
REPO_ROOT="$(cd "$(dirname "$SELF")/../.." && pwd)"
APP_DIR="$REPO_ROOT/crates/desktop"
DIST_DIR="$REPO_ROOT/dist"
TARGET_DIR="${CARGO_TARGET_DIR:-$REPO_ROOT/target}"
cd "$APP_DIR"

FORMATS="appimage,deb"
SKIP_COMPILE=0
while [ $# -gt 0 ]; do
    case "$1" in
        --formats) FORMATS="${2:?--formats needs a value}"; shift 2 ;;
        --skip-compile) SKIP_COMPILE=1; shift ;;
        -h|--help) awk 'NR > 1 && /^#/ { sub(/^# ?/, ""); print; next } NR > 1 { exit }' "$SELF"; exit 0 ;;
        *) echo "Unknown argument: $1 (see --help)" >&2; exit 2 ;;
    esac
done

need() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "$1 is required but is not installed. $2" >&2
        exit 1
    fi
}
need cargo "Install Rust: curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh"
need uv "Install it: curl -LsSf https://astral.sh/uv/install.sh | sh"
need pkg-config "Install it: sudo apt install pkg-config"

if ! pkg-config --exists alsa; then
    echo "ALSA development files are missing (needed by the audio backend)." >&2
    echo "  Debian/Ubuntu: sudo apt install libasound2-dev   Fedora: sudo dnf install alsa-lib-devel" >&2
    exit 1
fi
if [[ ",$FORMATS," == *",deb,"* ]]; then
    need dpkg-deb "The .deb needs dpkg (Debian/Ubuntu). Use --formats appimage on other distributions."
fi
if [[ ",$FORMATS," == *",appimage,"* ]]; then
    need file "Install it: sudo apt install file"
    # No FUSE in containers and WSL; the tools' bundled, outdated `strip` chokes on .relr.dyn sections.
    export APPIMAGE_EXTRACT_AND_RUN=1
    export NO_STRIP=true
    # cargo-packager saves AppRun as 0764, so the AppDir gets 0744, which appimagetool refuses since 2026-12.
    need curl "Install it: sudo apt install curl"
    apprun="${XDG_CACHE_HOME:-$HOME/.cache}/.cargo-packager/AppImage/AppRun-$(uname -m)"
    if [ ! -f "$apprun" ]; then
        mkdir -p "$(dirname "$apprun")"
        curl -fsSL --retry 3 --retry-connrefused -o "$apprun.part" \
            "https://github.com/tauri-apps/binary-releases/releases/download/apprun-old/AppRun-$(uname -m)"
        mv "$apprun.part" "$apprun"
    fi
    chmod 755 "$apprun"
fi

cargo_version="$(sed -n 's/^version *= *"\(.*\)"/\1/p' Cargo.toml | head -n1)"
packager_version="$(sed -n 's/^version *= *"\([^"]*\)".*/\1/p' Packager.toml | head -n1)"
if [ "$cargo_version" != "$packager_version" ]; then
    echo "Version mismatch: crates/desktop/Cargo.toml has $cargo_version," \
        "crates/desktop/Packager.toml has $packager_version." >&2
    exit 1
fi

if ! command -v cargo-packager >/dev/null 2>&1; then
    echo "[build-linux] Installing cargo-packager $PACKAGER_VERSION..." >&2
    "${LOCK[@]}" cargo install cargo-packager --locked -j "$JOBS" --version "$PACKAGER_VERSION"
fi

echo "[build-linux] Staging bundled resources..." >&2
# a static musl uv runs on every distribution
case "$(uname -m)" in
    aarch64|arm64) UV_TARGET=aarch64-unknown-linux-musl ;;
    *) UV_TARGET=x86_64-unknown-linux-musl ;;
esac
uv run --no-project --python 3.14 python "$REPO_ROOT/scripts/build/stage_resources.py" --uv "$UV_TARGET"

if [ "$SKIP_COMPILE" = "0" ]; then
    echo "[build-linux] Compiling the release binary..." >&2
    "${LOCK[@]}" cargo build --release --locked -j "$JOBS" -p mimvox -p mimvox-server -p mimvox-mcp
fi
for bin in "$BIN_NAME" "$SERVER_BIN" "$MCP_BIN"; do
    if [ ! -x "$TARGET_DIR/release/$bin" ]; then
        echo "Release binary not found: $TARGET_DIR/release/$bin" >&2
        exit 1
    fi
done

# cargo-packager resolves the binary through Packager.toml's binaries-dir (crates/desktop/target/release) even
# when --binaries-dir points elsewhere, so a build into another CARGO_TARGET_DIR is copied there first.
RELEASE_DIR="$TARGET_DIR/release"
if [ "$(realpath "$RELEASE_DIR")" != "$(realpath -m "$APP_DIR/target/release")" ]; then
    mkdir -p "$APP_DIR/target/release"
    cp -f "$RELEASE_DIR/$BIN_NAME" "$RELEASE_DIR/$SERVER_BIN" "$RELEASE_DIR/$MCP_BIN" "$APP_DIR/target/release/"
    RELEASE_DIR="$APP_DIR/target/release"
fi

mkdir -p "$DIST_DIR"
echo "[build-linux] Packaging ($FORMATS)..." >&2
"${LOCK[@]}" cargo packager --config Packager.toml --formats "$FORMATS" \
    --binaries-dir "$RELEASE_DIR" --out-dir "$DIST_DIR"

if [[ ",$FORMATS," == *",deb,"* ]]; then
    deb="$(ls -t "$DIST_DIR"/mimvox_"$cargo_version"_*.deb | head -n1)"
    "$REPO_ROOT/scripts/build/deb/finish.sh" "$deb"
    rm -f "$deb.sig" # it was made before finish.sh changed the package
fi

echo "[build-linux] Done. Installers in $DIST_DIR:" >&2
ls -lh "$DIST_DIR" | sed 's/^/  /' >&2
