#!/usr/bin/env bash
# The App Store screenshots of every listed language, from the store version's own scenes. No window is opened.
#   store_shots.sh <built store binary> <folder for the pictures>
set -euo pipefail
app="$1" out="$2"
data="$(mktemp -d)"
trap 'rm -rf "$data"' EXIT
# An empty data folder: the pictures show nothing of this Mac.
for lang in en uk; do
    mkdir -p "$out/$lang"
    n=1
    for scene in speak_done book_generating redub_dub_review record_summary_ready design-takes train-running; do
        MIMVOX_DATA="$data" MIMVOX_LANG=$lang "$app" --snap "$out/$lang/$n-$scene.png" --scene "$scene" \
            --size 1440x900 --scale 2 --settle --at 3 > /dev/null 2>&1
        n=$((n + 1))
    done
    MIMVOX_DATA="$data" MIMVOX_LANG=$lang "$app" --snap "$out/$lang/purchase-for-review.png" \
        --scene store-licence-buy --size 1440x900 --scale 2 --settle --at 3 > /dev/null 2>&1
done
