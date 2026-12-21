#!/bin/bash
# test.sh: an update from the package source, with small stand-in packages and a throwaway key. Runs as root in a
# container: docker run --rm -v "$PWD:/repo:ro" ubuntu:24.04 bash /repo/scripts/build/deb/test.sh
set -euo pipefail
export DEBIAN_FRONTEND=noninteractive
apt-get update -qq
apt-get install -y -qq --no-install-recommends dpkg-dev gnupg >/dev/null
here=$(cd "$(dirname "$0")" && pwd)
work=$(mktemp -d)
chmod 755 "$work"
cd "$work"
GNUPGHOME=$work/gpg
export GNUPGHOME
mkdir -m 700 "$GNUPGHOME"
key() { gpg --batch --quiet --passphrase '' --quick-generate-key "$1" ed25519 sign never; }
key right && key wrong
gpg --armor --export right > key.asc

arch=$(dpkg --print-architecture)
other=$([ "$arch" = amd64 ] && echo arm64 || echo amd64)
package() { # version [architecture]
    a=${2:-$arch}
    mkdir -p "p$1$a/DEBIAN" "p$1$a/usr/bin"
    printf '#!/bin/sh\necho %s\n' "$1" > "p$1$a/usr/bin/mimvox"
    chmod 755 "p$1$a/usr/bin/mimvox"
    printf 'Package: mimvox\nVersion: %s\nArchitecture: %s\nMaintainer: t <t@example.org>\nDescription: t\n' "$1" "$a" \
        > "p$1$a/DEBIAN/control"
    dpkg-deb -b "p$1$a" "mimvox_$1_$a.deb" >/dev/null
    MIMVOX_APT_URL="file:$work/source/" "$here/finish.sh" "mimvox_$1_$a.deb" key.asc
}
publish() { # version, key, [more packages]
    rm -rf source
    mkdir source
    cp "mimvox_$1_$arch.deb" "${@:3}" source/
    "$here/index.sh" source "$2"
}
expect() { # version, what was tried
    if [ "$(mimvox)" != "$1" ]; then echo "FAILED: $2: version $(mimvox), not $1" >&2; exit 1; fi
    echo "ok: $2"
}
refused() { if "$@" >/dev/null 2>&1; then echo "FAILED: not refused: $*" >&2; exit 1; fi; }
update=/usr/lib/mimvox/bin/apt-update
conf=/etc/apt/sources.list.d/mimvox.sources

for v in 1.0 2.0 3.0 4.0; do package "$v"; done
package 9.0 "$other"
dpkg -i "mimvox_1.0_$arch.deb" >/dev/null
dpkg --verify mimvox
test -f /usr/share/mime/packages/mimvox-licence.xml
echo "ok: the package knows the licence file type"

publish 1.0 right
refused "$update" download
expect 1.0 "nothing newer is an error for the app"

publish 2.0 right
"$update" download > progress
grep -q '^size:[0-9]' progress
expect 1.0 "a download installs nothing"
"$update" install
expect 2.0 "the update is installed"

publish 1.0 right
refused "$update" download
expect 2.0 "an older version is not installed"

publish 2.0 right "mimvox_9.0_$other.deb"
grep -q "^Architectures: .*$other" source/InRelease
refused "$update" download
expect 2.0 "a newer package for the other architecture is not installed"

publish 3.0 wrong
refused "$update" download
expect 2.0 "a source signed with another key is refused"

publish 3.0 right
cp "mimvox_4.0_$arch.deb" "source/mimvox_3.0_$arch.deb"
refused "$update" download
expect 2.0 "a package that differs from the signed list is refused"

publish 3.0 right
echo "deb [trusted=yes] file:/nowhere ./" > /etc/apt/sources.list.d/broken.list
"$update" download >/dev/null && "$update" install
expect 3.0 "somebody else's broken source does not stop the update"
rm /etc/apt/sources.list.d/broken.list

refused "$update"
refused "$update" "install; touch $work/hole"
refused "$update" remove
[ ! -e "$work/hole" ]
echo "ok: the helper takes only its two words"

echo "Enabled: no" >> "$conf"
publish 4.0 right
dpkg -i "mimvox_4.0_$arch.deb" >/dev/null
grep -qx "Enabled: no" "$conf"
expect 4.0 "an update keeps a source that was turned off"

apt-get remove -y -qq mimvox >/dev/null
apt-get update -qq
apt-get purge -y -qq mimvox >/dev/null
[ ! -e "$conf" ]
echo "ok: removing leaves apt working, purging removes the source"
