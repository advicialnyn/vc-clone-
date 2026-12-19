#!/usr/bin/env bash
# Builds dist/probe/Probe.app from a copy of this Mac's installed runtime, signs it for the sandbox and runs checks.
# The test speech is dist/probe/speech/take1.wav to take12.wav, made with `say`.
#   run.sh build            copy, compile and sign
#   run.sh store            then put in the runtime of dist/mas/Mimvox.app and every installed model
#   run.sh refresh          after a change to the launcher or the scripts only
#   run.sh run ARGS...      start it as Finder would, print what it said; see src/main.rs for ARGS
set -euo pipefail
HERE="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
ROOT="$(cd "$HERE/../../../.." && pwd)"
APP="$ROOT/dist/probe/Probe.app"
RUNTIME="${PROBE_RUNTIME:-$HOME/Library/Application Support/mimvox/runtime}"
ID=com.hevlich.mimvox.probe
IDENTITY="${PROBE_IDENTITY:-Apple Development}"

sign() { codesign --force --sign "$IDENTITY" --timestamp=none "$@" 2>&1 | grep -v 'replacing existing signature' || true; }

build() {
    rm -rf "$APP"
    local res="$APP/Contents/Resources" rt="$APP/Contents/Resources/runtime" env py
    mkdir -p "$APP/Contents/MacOS" "$rt/models"
    cargo build --release --manifest-path "$HERE/Cargo.toml" --target-dir "$ROOT/target/probe"
    cp "$ROOT/target/probe/release/mimvox-probe" "$APP/Contents/MacOS/Probe"
    for env in engine:3.14 holos:3.14 applio:3.12; do
        py="${env#*:}"; env="${env%:*}"
        cp -cR "$RUNTIME/python/cpython-$py-macos-aarch64-none/" "$rt/$env"
        cp -cR "$RUNTIME/$env/.venv/lib/python$py/site-packages/" "$rt/$env/lib/python$py/site-packages"
    done
    [ -d "$RUNTIME/engine/.venv/nltk_data" ] && cp -cR "$RUNTIME/engine/.venv/nltk_data" "$rt/engine/nltk_data"
    cp -cR "$RUNTIME/llama" "$RUNTIME/ffmpeg" "$rt/"
    cp -cR "$RUNTIME/models/" "$rt/models"
    mkdir "$rt/applio-src"
    (cd "$RUNTIME/applio" && find . -mindepth 1 -maxdepth 1 ! -name .venv ! -name .git ! -name logs -exec cp -cR {} "$rt/applio-src/" \;)
    mkdir -p "$res/engine" && cp -R "$ROOT/engine/src" "$res/engine/src" && cp -R "$ROOT/presets" "$res/presets"
    cp "$HERE"/*.py "$res/"
    cp -R "$ROOT/dist/probe/speech" "$res/speech"
    cp -cR "$RUNTIME/applio/logs/mute" "$rt/applio-src/mute" 2>/dev/null || true
    adapt "$rt"
    cat > "$APP/Contents/Info.plist" <<P
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>$ID</string>
<key>CFBundleExecutable</key><string>Probe</string>
<key>CFBundleName</key><string>Probe</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>1.0</string>
<key>CFBundleVersion</key><string>1</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSMicrophoneUsageDescription</key><string>Probe checks that recording works.</string>
</dict></plist>
P
    chmod -R u+w "$APP"
    xattr -cr "$APP"
    signall
}

# The same checks on the finished app's own runtime and engine, with this Mac's installed models.
store() {
    local mas="$ROOT/dist/mas/Mimvox.app/Contents/Resources" res="$APP/Contents/Resources"
    rm -rf "$res/runtime" "$res/engine" "$res/presets" "$res/models"
    cp -cR "$mas/runtime" "$mas/engine" "$mas/presets" "$res/"
    cp -cR "$RUNTIME/models" "$res/"
    mkdir -p "$res/applio" && cp -cR "$RUNTIME/applio/rvc" "$res/applio/"
    find "$res/applio" \( -name '*.py' -o -name '__pycache__' \) -prune -exec rm -rf {} +
    cp "$HERE"/*.py "$res/"
    chmod -R u+w "$APP" && xattr -cr "$APP"
    signall
}

# What the sandbox needs changed: semaphores named for the app group, training data loaded without worker processes.
adapt() {
    local site
    for site in "$1/engine/lib/python3.14/site-packages" "$1/holos/lib/python3.14/site-packages" \
        "$1/applio/lib/python3.12/site-packages"; do
        printf '%s\n' 'import multiprocessing.process as p' \
            'p.current_process()._config["semprefix"] = "73L32W9C88.mv/mp"' > "$site/sitecustomize.py"
    done
    sed -i '' -e 's/num_workers=2 if device.type == "mps" else 4,/num_workers=0,/' -e '/persistent_workers=True,/d' \
        -e '/prefetch_factor=2 if device.type == "mps" else 8,/d' "$1/applio-src/rvc/train/train.py"
    # Private names that libuv inside torch looks up to rename a process in Activity Monitor; without them it does not.
    find "$1" -name libtorch_cpu.dylib -exec perl -pi -e \
        's/_LS(ApplicationCheckIn|GetCurrentApplicationASN|SetApplicationInformationItem|SetApplicationLaunchServicesServerConnectionStatus)\0/_XX$1\0/g' {} +
}

signall() {
    local list="$ROOT/dist/probe/macho.txt"
    find "$APP/Contents/Resources" -type f \( -perm +111 -o -name '*.so' -o -name '*.dylib' \) -print0 |
        xargs -0 file | grep -E 'Mach-O' | grep -v 'for architecture' > "$list"
    # Libraries first, many at a time; then each program with the entitlements of a child.
    grep -v executable "$list" | sed 's/: *Mach-O.*//' | tr '\n' '\0' |
        xargs -0 -n 60 -P 4 codesign --force --sign "$IDENTITY" --timestamp=none 2>/dev/null
    grep executable "$list" | sed 's/: *Mach-O.*//' | while read -r exe; do
        sign -i "$ID.$(basename "$exe")" --entitlements "$HERE/../helper.entitlements" "$exe"
    done
    sign --entitlements "$HERE/../app.entitlements" "$APP"
    codesign --verify --strict --deep "$APP"
    echo "signed and verified: $(wc -l < "$list") Mach-O files, $(du -sh "$APP" | cut -f1)"
}

# Only the launcher and the scripts changed.
refresh() {
    cargo build --release --manifest-path "$HERE/Cargo.toml" --target-dir "$ROOT/target/probe" 2>&1 | grep -E '^error' -A9 || true
    cp "$ROOT/target/probe/release/mimvox-probe" "$APP/Contents/MacOS/Probe"
    cp "$HERE"/*.py "$APP/Contents/Resources/"
    sign --entitlements "$HERE/../app.entitlements" "$APP"
}

run() {
    local log="$ROOT/dist/probe/out.txt"
    : > "$log"
    open -n -W --stdout "$log" --stderr "$log" "$APP" --args "$@"
    cat "$log"
}

"${@:-build}"
