#!/bin/sh
# new-key.sh: makes the key that signs the apt source, once. The public half goes to mimvox-apt.asc (commit it), the
# secret half to the repository's secrets and to a backup file: without it, installed copies get no more updates.
set -eu
here=$(cd "$(dirname "$0")" && pwd)
public=$here/mimvox-apt.asc
backup=${1:-$HOME/mimvox-apt-secret-key.asc}
for f in "$public" "$backup"; do
    if [ -e "$f" ]; then echo "$f exists already." >&2; exit 1; fi
done
GNUPGHOME=$(mktemp -d)
export GNUPGHOME
trap 'gpgconf --kill all; rm -rf "$GNUPGHOME"' EXIT
gpg --batch --quiet --passphrase '' --quick-generate-key "Mimvox apt source" ed25519 sign never
(umask 077 && gpg --batch --armor --export-secret-keys > "$backup")
gh secret set APT_SIGNING_KEY --repo tarpetos/mimvox < "$backup"
gpg --armor --export > "$public"
echo "Commit $public. Keep $backup somewhere safe, outside this computer too."
