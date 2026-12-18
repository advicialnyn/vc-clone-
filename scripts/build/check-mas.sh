#!/bin/sh
# Refuses a Mac App Store build that our rules or Apple's would refuse.
# Usage: check-mas.sh <Mimvox.app or the mimvox binary>
set -eu
given=${1:?usage: check-mas.sh <Mimvox.app or the mimvox binary>}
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

exit $fail
