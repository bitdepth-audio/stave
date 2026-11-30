#!/usr/bin/env bash
# Add this version's DMG (build/Bitdepth-<version>.dmg, from dmg.sh) to
# the appcast with its size and SHA-256. Upload the DMG to --url, then
# publish the appcast at the URL build-release.sh baked into the app.
#
#   scripts/ship/appcast.sh --url https://…/Bitdepth-<version>.dmg [--appcast FILE] [--notes FILE] [--dry-run]
#
# --appcast defaults to build/ship/appcast.json; start from the published
# appcast so earlier releases stay listed.
set -euo pipefail
source "$(dirname "$0")/lib.sh"

URL=""
APPCAST=$OUT/appcast.json
NOTES=()
while (( $# )); do
  case "$1" in
    --dry-run) DRY_RUN=1 ;;
    --url) URL=${2:?--url needs a URL}; shift ;;
    --appcast) APPCAST=${2:?--appcast needs a file}; shift ;;
    --notes) NOTES=(--notes "${2:?--notes needs a file}"); shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
[[ -n $URL ]] || { echo "--url is required (where the DMG will be downloaded from)" >&2; exit 2; }
DMG=build/Bitdepth-$VERSION.dmg
if (( ! DRY_RUN )) && [[ ! -f $DMG ]]; then
  echo "no $DMG: run scripts/ship/dmg.sh first" >&2
  exit 1
fi

run mkdir -p "$(dirname "$APPCAST")"
run cargo run -q --release -p bitdepth-update --bin bitdepth-appcast -- add \
  --appcast "$APPCAST" --dmg "$DMG" --version "$VERSION" --url "$URL" \
  --date "$(date +%F)" --minimum-macos 11.0 ${NOTES[@]+"${NOTES[@]}"}

# Appcast signing goes here once it exists: sign $APPCAST and publish
# the signature beside it (crates/bitdepth-update/src/signature.rs,
# docs/shipping.md "Appcast signing").
echo "$APPCAST"
