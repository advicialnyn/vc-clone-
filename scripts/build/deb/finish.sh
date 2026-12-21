#!/bin/sh
# finish.sh FILE.deb [KEY.asc]: adds what cargo-packager cannot: the package source, signed with KEY, and the updater.
set -eu
umask 022
deb=$(realpath "$1")
here=$(cd "$(dirname "$0")" && pwd)
key=${2:-$here/mimvox-apt.asc}
url=${MIMVOX_APT_URL:-https://github.com/tarpetos/mimvox/releases/latest/download/}
if [ ! -f "$key" ]; then
    echo "[deb] $key is missing: this package gets no updates from apt." >&2
    exit 0
fi
root=$(mktemp -d)
trap 'rm -rf "$root"' EXIT
chmod 755 "$root"
dpkg-deb -R "$deb" "$root"
install -Dm755 "$here/apt-update" "$root/usr/lib/mimvox/bin/apt-update"
install -Dm644 "$here/io.github.tarpetos.mimvox.policy" \
    "$root/usr/share/polkit-1/actions/io.github.tarpetos.mimvox.policy"
# shared-mime-info's trigger reads it at install, so a licence file opens the app before its first start.
install -Dm644 "$here/../../../crates/desktop/mimvox-licence.xml" "$root/usr/share/mime/packages/mimvox-licence.xml"
sources=etc/apt/sources.list.d/mimvox.sources
install -d "$root/etc/apt/sources.list.d"
{
    echo "# Mimvox updates. Add the line \"Enabled: no\" to turn them off."
    echo "Types: deb"
    echo "URIs: $url"
    echo "Suites: ./"
    echo "Architectures: $(dpkg-deb -f "$deb" Architecture)"
    echo "Signed-By:"
    sed 's/^$/./; s/^/ /' "$key"
} > "$root/$sources"
chmod 644 "$root/$sources"
# A conffile: an update keeps the user's change or removal of it.
echo "/$sources" > "$root/DEBIAN/conffiles"
echo "Recommends: pkexec | policykit-1, ca-certificates" >> "$root/DEBIAN/control"
(cd "$root" && find usr etc -type f -print0 | sort -z | xargs -0 md5sum > DEBIAN/md5sums)
dpkg-deb --root-owner-group -Zgzip -b "$root" "$deb" >/dev/null
echo "[deb] $(basename "$deb") updates from $url" >&2
