#!/bin/sh
# llama-server for the Mac App Store build: setup's llama.cpp release, arm64, macOS 14, Metal shaders embedded and
# ggml linked in statically, so it needs no library beside it. Writes dist/mas-tools/llama-server.
set -eu

ROOT=$(cd "$(dirname "$0")/../.." && pwd)
WORK=${MAS_WORK:-$ROOT/dist/mas-src}
OUT=$ROOT/dist/mas-tools
RELEASE=$(sed -n 's/^LLAMA_RELEASE = "\(.*\)"$/\1/p' "$ROOT/tools/setup/setup.py")
URL="https://github.com/ggml-org/llama.cpp/archive/refs/tags/$RELEASE.tar.gz"
# Pinned with the release: a new LLAMA_RELEASE in setup needs its checksum here.
SHA256_b12818=d6c6b55efa23fca11ba5b98428dbb97606720348737b5ab7fef269f0e6bcfd42
SUM=$(eval "echo \${SHA256_$RELEASE:-}")
if [ -z "$SUM" ]; then
    echo "build-llama: no checksum for llama.cpp $RELEASE" >&2
    exit 1
fi

file="$WORK/downloads/llama.cpp-$RELEASE.tar.gz"
mkdir -p "$WORK/downloads" "$OUT"
[ -f "$file" ] || curl -sfL --max-time 600 -o "$file" "$URL"
got=$(shasum -a 256 "$file" | cut -d' ' -f1)
if [ "$got" != "$SUM" ]; then
    echo "build-llama: $file has SHA-256 $got, not $SUM" >&2
    exit 1
fi
src="$WORK/build/llama.cpp-$RELEASE"
rm -rf "$src"
mkdir -p "$src"
tar -xf "$file" -C "$src" --strip-components 1

cmake -S "$src" -B "$src/build" -G Ninja -DCMAKE_BUILD_TYPE=Release \
    -DCMAKE_OSX_ARCHITECTURES=arm64 -DCMAKE_OSX_DEPLOYMENT_TARGET=14.0 \
    -DCMAKE_C_FLAGS="-ffile-prefix-map=$src=." -DCMAKE_CXX_FLAGS="-ffile-prefix-map=$src=." \
    -DBUILD_SHARED_LIBS=OFF -DGGML_NATIVE=OFF -DGGML_METAL=ON -DGGML_METAL_EMBED_LIBRARY=ON \
    -DLLAMA_CURL=OFF -DLLAMA_OPENSSL=OFF -DLLAMA_BUILD_TESTS=OFF -DLLAMA_BUILD_EXAMPLES=OFF \
    -DLLAMA_BUILD_SERVER=ON -DLLAMA_BUILD_NUMBER="${RELEASE#b}" -DLLAMA_BUILD_COMMIT="$RELEASE" >/dev/null
cmake --build "$src/build" --target llama-server >/dev/null
cp "$src/build/bin/llama-server" "$OUT/llama-server"
strip -x "$OUT/llama-server"

if otool -L "$OUT/llama-server" | grep -v ':$' | grep -v -e '/usr/lib/' -e '/System/Library/'; then
    echo "build-llama: a library from outside the system is linked" >&2
    exit 1
fi
"$OUT/llama-server" --version >/dev/null 2>&1 || { echo "build-llama: llama-server does not start" >&2; exit 1; }
{
    echo "# Sources of dist/mas-tools/llama-server: name, address, SHA-256, licence"
    echo "llama.cpp-$RELEASE|$URL|$SUM|MIT"
} >"$OUT/SOURCES.llama.txt"
echo "build-llama: $OUT/llama-server"
