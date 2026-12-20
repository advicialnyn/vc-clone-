#!/bin/sh
# Refuses a Mac App Store build that our rules or Apple's would refuse.
# Usage: check-mas.sh [--distribution] <Mimvox.app or the mimvox binary>
set -eu
distribution=0
[ "${1:-}" = --distribution ] && { distribution=1; shift; }
given=${1:?usage: check-mas.sh [--distribution] <Mimvox.app or the mimvox binary>}
bin=$given
[ -d "$given" ] && bin="$given/Contents/MacOS/mimvox"
fail=0
refuse() {
    echo "check-mas: $*" >&2
    fail=1
}

said=$(strings -a "$bin")
for word in latest.json api.github.com /commercial /waitlist; do
    case $said in *"$word"*) refuse "$bin names $word" ;; esac
done

# Private window-server calls: CGS or SLS and a capital (CGSession... and CGShielding... are public).
private=$(nm -u "$bin" | grep -E '^_(CGS|SLS)[A-Z]' || true)
[ -z "$private" ] || refuse "$bin calls private functions: $private"
for word in _wantsKeyDownForEvent busyButClickableCursor _helpCursor _zoomInCursor _zoomOutCursor _windowResize \
    SetsCursorInBackground CGSSetConnectionProperty _CGSDefaultConnection CGSMainConnectionID; do
    case $said in *"$word"*) refuse "$bin names the private $word" ;; esac
done

[ -d "$given" ] || exit $fail
app=$given
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT

# Every Mach-O file: signed, arm64 only, for macOS 14 or older.
find "$app/Contents" -type f \( -perm +111 -o -name '*.so' -o -name '*.dylib' \) -print0 | xargs -0 file -0 |
    tr '\0' '\t' | grep 'Mach-O' | grep -v 'for architecture' > "$work/macho"
cut -f1 "$work/macho" | tr '\n' '\0' | xargs -0 -n 40 -P 8 sh -c '
    for f; do
        codesign --verify --strict "$f" 2>/dev/null || echo "$f is not signed"
        archs=$(lipo -archs "$f" 2>/dev/null)
        [ "$archs" = arm64 ] || echo "$f is built for $archs, not arm64 alone"
        minos=$(otool -l "$f" | awk "/LC_BUILD_VERSION/ {b = 1} /LC_VERSION_MIN_MACOSX/ {v = 1}
            b && \$1 == \"minos\" {print \$2; exit} v && \$1 == \"version\" {print \$2; exit}")
        [ "$(printf "%s\n14.0\n" "$minos" | sort -V | tail -n1)" = 14.0 ] || echo "$f needs macOS $minos"
    done' sh > "$work/files"
while IFS= read -r line; do refuse "$line"; done < "$work/files"

# Programs other than the app itself: exactly the two entitlements of a sandboxed child.
keys() { codesign -d --entitlements - --xml "$1" 2>/dev/null | plutil -convert json -o - - 2>/dev/null | tr -d '{} ' | tr ',' '\n'; }
grep executable "$work/macho" | cut -f1 > "$work/exes"
while IFS= read -r exe; do
    [ "$exe" = "$bin" ] && continue
    got=$(keys "$exe" | sort | tr -d '\n')
    [ "$got" = '"com.apple.security.app-sandbox":true"com.apple.security.inherit":true' ] ||
        refuse "$exe has the entitlements $got, not exactly app-sandbox and inherit"
done < "$work/exes"
keys "$bin" | grep -q '"com.apple.security.app-sandbox":true' || refuse "$bin is not sandboxed"
if [ "$distribution" = 1 ]; then
    while IFS= read -r exe; do
        keys "$exe" | grep -q get-task-allow && refuse "$exe may be debugged (get-task-allow)"
    done < "$work/exes"
    [ -f "$app/Contents/embedded.provisionprofile" ] || refuse "$app has no provisioning profile"
fi

found=$(find "$app" -xattrname com.apple.quarantine | head -n 3)
[ -z "$found" ] || refuse "quarantined: $found"
# Names App Review's scan refused in 0.13.2 (Tk, pyarrow's S3 part, scipy on Accelerate's old BLAS).
refused='^_(CCCryptorGCM|NSWindowDidOrderOnScreenNotification$|[sdcz](axpy|copy|gemm|gemv|swap|trsm|trsv)$|lsame_$|xerbla_array__$|dcabs1_$)'
found=$(find "$app" -type f \( -name '*.so' -o -name '*.dylib' \) -exec nm -u -A {} + 2>/dev/null |
    awk -v r="$refused" '$NF ~ r' | head -n 3)
[ -z "$found" ] || refuse "names App Review refuses: $found"

found=$(find "$app" ! -type l ! -perm -004 | head -n 3)
[ -z "$found" ] || refuse "not readable by everyone (Apple's error 90255): $found"

# What the runtime staging takes out (scripts/build/stage_runtime.py), checked again in the finished app.
found=$(find "$app" \( -name uv -o -name uvx -o -name setup.py -o -name mimvox-server -o -name mimvox-mcp \
    -o -name pip -o -name ensurepip \) | head -n 5)
[ -z "$found" ] || refuse "installers or other programs: $found"
found=$(grep -rlaF -e itms-services -e _LSApplicationCheckIn -e _LSSetApplicationInformationItem "$app" | head -n 5 || true)
[ -z "$found" ] || refuse "names Apple's scan refuses: $found"
found=$(grep -rlaF "$HOME" "$app" | head -n 5 || true)
[ -z "$found" ] || refuse "paths of this Mac: $found"
find "$app" -path '*.dist-info/METADATA' -print0 | xargs -0 awk '
    /^$/ {nextfile}
    /^(License|Classifier: License)/ && /GPL|General Public/ && !/LGPL|Lesser|Library/ {print FILENAME; nextfile}' \
    > "$work/gpl"
while IFS= read -r meta; do refuse "GPL: ${meta%/METADATA}"; done < "$work/gpl"

exit $fail
