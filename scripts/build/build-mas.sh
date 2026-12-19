#!/usr/bin/env bash
# Build Mimvox for the Mac App Store: dist/mas/Mimvox.app, and with --identity distribution also the .pkg to upload.
#
#   --identity development|distribution   who signs (default development: runs on this Mac only)
#   --build N                             CFBundleVersion; for distribution higher than "- Last Mac build: N" in
#                                         .claude/app-store-release.md
#   --skip-compile                        reuse target/mas's binary
#
# Needs, made beforehand: dist/mas-tools (build-ffmpeg-lgpl.sh, build-llama.sh) and dist/mas-runtime
# (stage_runtime.py). Distribution also needs MAS_PROFILE, the App Store provisioning profile's path.
# MAS_IDENTITY and MAS_INSTALLER_IDENTITY override the certificate names.
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/../.." && pwd)"
APPSTORE="$ROOT/crates/desktop/appstore"
OUT="$ROOT/dist/mas"
APP="$OUT/Mimvox.app"
ID=com.hevlich.mimvox
TEAM=73L32W9C88

identity=development
build=""
compile=1
while [ $# -gt 0 ]; do
    case "$1" in
        --identity) identity="${2:?--identity needs development or distribution}"; shift 2 ;;
        --build) build="${2:?--build needs a number}"; shift 2 ;;
        --skip-compile) compile=0; shift ;;
        -h|--help) sed -n '2,11s/^# \{0,1\}//p' "$0"; exit 0 ;;
        *) echo "Unknown argument: $1 (see --help)" >&2; exit 2 ;;
    esac
done
case "$identity" in
    development) sign_as="${MAS_IDENTITY:-Apple Development}"; build="${build:-1}" ;;
    distribution) sign_as="${MAS_IDENTITY:-Apple Distribution}" ;;
    *) echo "--identity is development or distribution, not $identity" >&2; exit 2 ;;
esac
say() { echo "[build-mas] $*" >&2; }
die() { echo "build-mas: $*" >&2; exit 1; }

version="$(sed -n 's/^version *= *"\(.*\)"/\1/p' "$ROOT/crates/desktop/Cargo.toml" | head -n1)"
if [ "$identity" = distribution ]; then
    [[ "$build" =~ ^[0-9]+$ ]] || die "a distribution build needs --build N"
    last="$(sed -n 's/^- Last Mac build: *\([0-9]*\).*/\1/p' "$ROOT/.claude/app-store-release.md" 2>/dev/null | head -n1)"
    [ -z "$last" ] || [ "$build" -gt "$last" ] || die "build $build is not higher than the last Mac build, $last"
    [ -f "${MAS_PROFILE:-}" ] || die "MAS_PROFILE must name the App Store provisioning profile"
fi
# stage_runtime.py writes sizes.json last: without it the staging stopped halfway.
for need in dist/mas-tools/ffmpeg dist/mas-tools/ffprobe dist/mas-tools/llama-server dist/mas-runtime/sizes.json; do
    [ -e "$ROOT/$need" ] || die "$need is missing: see the build order in scripts/build/README.md"
done

bin="$ROOT/target/mas/aarch64-apple-darwin/release/mimvox"
if [ "$compile" = 1 ]; then
    say "Compiling the store binary..."
    # Panic and C assert messages carry source paths: the cargo registry's and this checkout's are under $HOME.
    (cd "$ROOT" && MACOSX_DEPLOYMENT_TARGET=14.0 RUSTFLAGS="--remap-path-prefix=$HOME=~" \
        CFLAGS="-ffile-prefix-map=$HOME=~" cargo build --release --locked -p mimvox --no-default-features \
        --features appstore --target aarch64-apple-darwin --target-dir target/mas)
fi
[ -x "$bin" ] || die "no binary at $bin"

say "Assembling $APP..."
rm -rf "$APP"
res="$APP/Contents/Resources"
rt="$res/runtime"
mkdir -p "$APP/Contents/MacOS" "$rt/ffmpeg" "$rt/llama"
cp "$bin" "$APP/Contents/MacOS/mimvox"
# The debug map names the object files under target/.
strip -S -x "$APP/Contents/MacOS/mimvox"
cp "$APPSTORE/Info.plist" "$APP/Contents/Info.plist"
plutil -replace CFBundleShortVersionString -string "$version" "$APP/Contents/Info.plist"
plutil -replace CFBundleVersion -string "$build" "$APP/Contents/Info.plist"
printf 'APPL????' > "$APP/Contents/PkgInfo"
cp "$ROOT/tools/release/icons/icon.icns" "$res/icon.icns"
cp -R "$ROOT"/crates/desktop/macos/*.lproj "$res/"
rsync -a --exclude __pycache__ --exclude '*.pyc' "$ROOT/engine/src/" "$res/engine/src/"
rsync -a --exclude __pycache__ "$ROOT/presets/" "$res/presets/"
cp "$ROOT/DISCLAIMER.md" "$res/"
# Opened from Settings, so the names end in .txt.
cp "$ROOT/APP-STORE-LICENSE.md" "$res/Licence.txt"
python3 "$ROOT/scripts/build/notices_mas.py" "$res/Notices.txt"
# Only the version: the app writes it to runtime.toml, so the bundled runtime is never older than the app.
mkdir -p "$res/tools/setup" && cp "$ROOT/tools/setup/runtime_version.txt" "$res/tools/setup/"
for env in "$ROOT"/dist/mas-runtime/*/; do
    cp -cR "${env%/}" "$rt/"
done
cp "$ROOT"/dist/mas-tools/{ffmpeg,ffprobe,SOURCES.ffmpeg.txt} "$rt/ffmpeg/"
cp "$ROOT"/dist/mas-tools/{llama-server,SOURCES.llama.txt} "$rt/llama/"
# The bundle is read-only once signed: the engine's own .pyc files are written now, named as inside the app.
"$rt/engine/bin/python3.14" -I -m compileall -q -j0 -s "$res" -p /Resources "$res/engine/src" >/dev/null
[ -z "${MAS_PROFILE:-}" ] || cp "$MAS_PROFILE" "$APP/Contents/embedded.provisionprofile"

macho="$OUT/macho.txt"
find "$res" -type f \( -perm +111 -o -name '*.so' -o -name '*.dylib' \) -print0 | xargs -0 file -0 | tr '\0' '\t' |
    grep 'Mach-O' | grep -v 'for architecture' > "$macho"
say "Thinning universal files to arm64..."
grep universal "$macho" | cut -f1 | while IFS= read -r f; do
    lipo -thin arm64 -output "$f.arm64" "$f" && mv "$f.arm64" "$f"
done
chmod -R u+w "$APP"
xattr -cr "$APP"

say "Signing as $sign_as ($(wc -l < "$macho" | tr -d ' ') Mach-O files)..."
stamp=(--timestamp=none)
[ "$identity" = distribution ] && stamp=(--timestamp)
grep -v executable "$macho" | cut -f1 | tr '\n' '\0' |
    xargs -0 -n 60 -P 4 codesign --force --sign "$sign_as" "${stamp[@]}"
grep executable "$macho" | cut -f1 | while IFS= read -r exe; do
    codesign --force --sign "$sign_as" "${stamp[@]}" -i "$ID.$(basename "$exe")" \
        --entitlements "$APPSTORE/helper.entitlements" "$exe"
done
entitlements="$APPSTORE/app.entitlements"
if [ "$identity" = distribution ]; then
    # The profile grants these two; a development build without a profile must not claim them.
    entitlements="$OUT/app.entitlements"
    cp "$APPSTORE/app.entitlements" "$entitlements"
    /usr/libexec/PlistBuddy -c "Add :com.apple.application-identifier string $TEAM.$ID" \
        -c "Add :com.apple.developer.team-identifier string $TEAM" "$entitlements"
fi
codesign --force --sign "$sign_as" "${stamp[@]}" --entitlements "$entitlements" "$APP"
codesign --verify --strict "$APP"

say "Checking..."
check=("$ROOT/scripts/build/check-mas.sh")
[ "$identity" = distribution ] && check+=(--distribution)
"${check[@]}" "$APP"

if [ "$identity" = distribution ]; then
    pkg="$OUT/Mimvox-$version-$build.pkg"
    productbuild --component "$APP" /Applications --sign "${MAS_INSTALLER_IDENTITY:-3rd Party Mac Developer Installer}" "$pkg"
    say "Done: $pkg"
else
    say "Done: $APP"
fi
