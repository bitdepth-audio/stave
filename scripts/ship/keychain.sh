#!/usr/bin/env bash
# The signing keychain of one ship run (ci/ship.yaml): a keychain made for
# the run with a random password, holding the Developer ID certificates,
# and a notarytool profile in it from the App Store Connect API key.
#
#   eval "$(scripts/ship/keychain.sh create <dir>)"   # prints the exports
#   scripts/ship/keychain.sh delete <dir>
#
# The credentials come from the environment the run was lent (the same
# names .github/workflows/release.yml takes from GitHub's secrets):
#
#   MACOS_CERTIFICATE_P12_BASE64, MACOS_CERTIFICATE_PASSWORD
#       Developer ID Application (.p12, base64): codesign
#   MACOS_INSTALLER_P12_BASE64, MACOS_INSTALLER_PASSWORD
#       Developer ID Installer (.p12, base64): productbuild, pkgbuild
#   NOTARY_API_KEY_P8_BASE64, NOTARY_API_KEY_ID, NOTARY_API_ISSUER
#       App Store Connect API key (Developer role): notarytool
#
# A missing one fails `create` naming it. Decoded files live in <dir> only
# while they are imported; no value is printed, and this script never
# runs under `set -x`. `create` prints the variables scripts/lib/sign-macos.sh
# and mac-ship.sh read: STAVE_SIGN_IDENTITY, STAVE_INSTALLER_IDENTITY (the
# certificates' SHA-1s), STAVE_NOTARY_PROFILE and STAVE_SHIP_KEYCHAIN.
set -euo pipefail
set +x
(( $# == 2 )) || { echo "usage: $0 create|delete <dir>" >&2; exit 2; }
action=$1
dir=$2
keychain="$dir/ship-signing.keychain-db"
PROFILE=bitdepth-ship

delete() {
  if [[ -f "$keychain" ]]; then
    security delete-keychain "$keychain" || true
  fi
  rm -f "$dir/cert.p12" "$dir/notary-key.p8"
}

case "$action" in
  delete) delete; exit 0 ;;
  create) ;;
  *) echo "usage: $0 create|delete <dir>" >&2; exit 2 ;;
esac

missing=()
for v in MACOS_CERTIFICATE_P12_BASE64 MACOS_CERTIFICATE_PASSWORD MACOS_INSTALLER_P12_BASE64 MACOS_INSTALLER_PASSWORD \
  NOTARY_API_KEY_P8_BASE64 NOTARY_API_KEY_ID NOTARY_API_ISSUER; do
  [[ -n "${!v:-}" ]] || missing+=("$v")
done
if (( ${#missing[@]} )); then
  echo "no signing credentials: ${missing[*]} not set (lent to the ship step from the owner's ctrl secrets; bitdepth-audio.work m-b1a0c102)" >&2
  exit 1
fi

mkdir -p "$dir"
trap 'rm -f "$dir/cert.p12" "$dir/notary-key.p8"' EXIT
password=$(openssl rand -hex 24)
delete
security create-keychain -p "$password" "$keychain" >&2
security set-keychain-settings -lut 21600 "$keychain" >&2
security unlock-keychain -p "$password" "$keychain" >&2

import() { # <base64 p12> <p12 password>
  (umask 077 && printf '%s' "$1" | base64 --decode > "$dir/cert.p12")
  security import "$dir/cert.p12" -k "$keychain" -P "$2" -f pkcs12 \
    -T /usr/bin/codesign -T /usr/bin/pkgbuild -T /usr/bin/productbuild -T /usr/bin/productsign >&2
  rm -f "$dir/cert.p12"
}
import "$MACOS_CERTIFICATE_P12_BASE64" "$MACOS_CERTIFICATE_PASSWORD"
import "$MACOS_INSTALLER_P12_BASE64" "$MACOS_INSTALLER_PASSWORD"
security set-key-partition-list -S apple-tool:,apple:,codesign: -s -k "$password" "$keychain" >/dev/null
# First in the search list, so codesign, productbuild and notarytool find it.
existing=()
while IFS= read -r k; do existing+=("$k"); done < <(security list-keychains -d user | sed 's/^ *"//; s/"$//')
security list-keychains -d user -s "$keychain" "${existing[@]}" >&2

(umask 077 && printf '%s' "$NOTARY_API_KEY_P8_BASE64" | base64 --decode > "$dir/notary-key.p8")
xcrun notarytool store-credentials "$PROFILE" --key "$dir/notary-key.p8" --key-id "$NOTARY_API_KEY_ID" \
  --issuer "$NOTARY_API_ISSUER" --keychain "$keychain" >&2
rm -f "$dir/notary-key.p8"

# identity <kind>: the SHA-1 of the one valid "<kind>: …" certificate in
# this keychain (both kinds are listed by `find-identity -v`, which
# matches any policy).
identity() {
  local hashes
  hashes=$(security find-identity -v "$keychain" | grep -F "\"$1: " | awk '{print $2}' | sort -u)
  case "$(printf '%s\n' "$hashes" | grep -c .)" in
    1) echo "$hashes" ;;
    0) echo "the $1 certificate is not a valid identity (expired, or its key is missing from the .p12)" >&2; return 1 ;;
    *) echo "the $1 .p12 holds more than one identity: export only the current one" >&2; return 1 ;;
  esac
}
app=$(identity "Developer ID Application")
installer=$(identity "Developer ID Installer")
printf 'export STAVE_SIGN_IDENTITY=%q STAVE_INSTALLER_IDENTITY=%q STAVE_NOTARY_PROFILE=%q STAVE_SHIP_KEYCHAIN=%q\n' \
  "$app" "$installer" "$PROFILE" "$keychain"
