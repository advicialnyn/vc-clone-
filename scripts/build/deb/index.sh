#!/bin/sh
# index.sh FOLDER KEY_ID: writes Packages and the signed InRelease for the .deb in FOLDER, which makes the folder an
# apt source. Needs dpkg-dev and the secret key in gpg.
set -eu
cd "$1"
rm -f Packages InRelease
dpkg-scanpackages --multiversion . > Packages
[ -s Packages ]
{
    echo "Origin: Mimvox"
    echo "Label: Mimvox"
    echo "Suite: stable"
    echo "Architectures: $(sed -n 's/^Architecture: //p' Packages | sort -u | xargs)"
    echo "Date: $(LC_ALL=C date -Ru)"
    echo "SHA256:"
    echo " $(sha256sum Packages | cut -d' ' -f1) $(stat -c%s Packages) Packages"
} | gpg --batch --yes --local-user "$2" --digest-algo SHA512 --clearsign -o InRelease
