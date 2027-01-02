#!/usr/bin/env bash
# The Bitdepth plugins installer: one signed .pkg that puts every plugin
# where every Mac DAW looks, one choice per format:
#
#   VST3        → /Library/Audio/Plug-Ins/VST3         audio.bitdepth.plugins.vst3
#   CLAP        → /Library/Audio/Plug-Ins/CLAP         audio.bitdepth.plugins.clap
#   Audio Unit  → /Library/Audio/Plug-Ins/Components   audio.bitdepth.plugins.au
#   Presets     → /Library/Audio/Presets               audio.bitdepth.plugins.presets
#
# (the factory presets as .vstpreset files, <Vendor>/<Plugin>/, where
# VST3 hosts and the plugins' CLAP preset discovery look),
# plus, always, "Uninstall Bitdepth Plugins.command" and Uninstall.txt in
# /Library/Application Support/Bitdepth Plugins (audio.bitdepth.plugins.support).
# The bundles must already be signed (and stapled) by mac-ship.sh; this
# signs the package with the Developer ID Installer identity
# STAVE_INSTALLER_IDENTITY. Notarizing and stapling the package is the
# caller's (mac-ship.sh). Only the bundles named on the command line go
# in, so a single-plugin shop product is the same script with one name.
#
#   scripts/ship/plugins-pkg.sh <plugins dir> <out.pkg> [--only Bitdepth<Name>]... [--dry-run]
#
# <plugins dir> is bitdepth-plugins.sh's output: VST3/, CLAP/, Components/,
# Presets/.
set -euo pipefail
source "$(dirname "$0")/lib.sh"
(( $# >= 2 )) || { echo "usage: $0 <plugins dir> <out.pkg> [--only Bitdepth<Name>]... [--dry-run]" >&2; exit 2; }
SRC=$1
PKG=$2
shift 2
only=()
while (( $# )); do
  case "$1" in
    --dry-run) DRY_RUN=1 ;;
    --only) only+=("${2:?--only needs a plugin name}"); shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
  shift
done
(( DRY_RUN )) || [[ -n "${STAVE_INSTALLER_IDENTITY:-}" ]] || { echo "STAVE_INSTALLER_IDENTITY is not set: no Developer ID Installer identity to sign the package" >&2; exit 1; }

STAGE=$OUT/pkg
# format: <folder in SRC> <extension> <identifier suffix> <install folder> <title>
FORMATS=(
  "VST3 vst3 vst3 VST3 VST3"
  "CLAP clap clap CLAP CLAP"
  "Components component au Components Audio_Unit"
)

wanted() {
  local base=$1 n
  (( ${#only[@]} )) || return 0
  for n in "${only[@]}"; do [[ $base == "$n" ]] && return 0; done
  return 1
}

uninstall_notes() {
  cat <<TXT
Bitdepth Plugins $VERSION

Installs the Bitdepth plugins for every DAW on this Mac. Choose the
formats on the next screen (Customize):

  VST3        /Library/Audio/Plug-Ins/VST3
  CLAP        /Library/Audio/Plug-Ins/CLAP
  Audio Unit  /Library/Audio/Plug-Ins/Components
  Presets     /Library/Audio/Presets (the factory presets, for your
              DAW's preset browser)

Restart your DAW (or rescan its plugins) to see them. Requires macOS 11
or later on Apple Silicon.

To uninstall, double-click

  /Library/Application Support/Bitdepth Plugins/Uninstall Bitdepth Plugins.command

It removes only the plugins and presets this installer put there and
forgets its receipts. By hand, the same thing is:

  sudo rm -rf /Library/Audio/Plug-Ins/VST3/Bitdepth*.vst3 \\
              /Library/Audio/Plug-Ins/CLAP/Bitdepth*.clap \\
              /Library/Audio/Plug-Ins/Components/Bitdepth*.component \\
              "/Library/Audio/Presets/Bitdepth Audio" \\
              "/Library/Application Support/Bitdepth Plugins"
  for f in vst3 clap au presets support; do sudo pkgutil --forget audio.bitdepth.plugins.\$f; done
TXT
}

# A choice's line on the Customize screen.
describe() {
  if [[ $1 == presets ]]; then
    echo "The factory presets, in /Library/Audio/Presets, for your DAW's preset browser."
  else
    echo "The plugins as $2, in /Library/Audio/Plug-Ins/$3."
  fi
}

# The installer's distribution: a choice per format, all selected, and
# the uninstaller always.
distribution() {
  local c id title folder
  cat <<XML
<?xml version="1.0" encoding="utf-8"?>
<installer-gui-script minSpecVersion="2">
  <title>Bitdepth Plugins $VERSION</title>
  <readme file="ReadMe.txt"/>
  <options customize="allow" require-scripts="false" hostArchitectures="arm64"/>
  <domains enable_localSystem="true"/>
  <os-version min="11.0"/>
  <choices-outline>
XML
  for c in "${choices[@]}"; do echo "    <line choice=\"${c%% *}\"/>"; done
  cat <<XML
    <line choice="support"/>
  </choices-outline>
XML
  for c in "${choices[@]}"; do
    id=${c%% *}
    folder=${c##* }
    title=${c#* }
    title=${title% *}
    cat <<XML
  <choice id="$id" title="$title" description="$(describe "$id" "$title" "$folder")">
    <pkg-ref id="audio.bitdepth.plugins.$id"/>
  </choice>
  <pkg-ref id="audio.bitdepth.plugins.$id" version="$VERSION">$id.pkg</pkg-ref>
XML
  done
  cat <<XML
  <choice id="support" visible="false" title="Uninstaller">
    <pkg-ref id="audio.bitdepth.plugins.support"/>
  </choice>
  <pkg-ref id="audio.bitdepth.plugins.support" version="$VERSION">support.pkg</pkg-ref>
</installer-gui-script>
XML
}

run rm -rf "$STAGE"
run mkdir -p "$STAGE/components"
choices=()
for f in "${FORMATS[@]}"; do
  read -r dir ext id folder title <<<"$f"
  root="$STAGE/root-$id"
  run mkdir -p "$root"
  count=0
  for b in "$SRC/$dir"/*."$ext"; do
    [[ -e $b ]] || continue
    wanted "$(basename "$b" ".$ext")" || continue
    run ditto "$b" "$root/$(basename "$b")"
    count=$((count + 1))
  done
  if (( ! count && ! DRY_RUN )); then
    echo "note: no .$ext bundles in $SRC/$dir: no $title choice" >&2
    continue
  fi
  # Not relocatable: Installer would otherwise "upgrade" a copy of the
  # same bundle id wherever it finds one (a build folder) instead of
  # installing where the package says (as scripts/lib/sign-macos.sh).
  run pkgbuild --analyze --root "$root" "$STAGE/$id.plist"
  run python3 -c 'import plistlib, sys
p = sys.argv[1]
items = plistlib.load(open(p, "rb"))
for item in items:
    item["BundleIsRelocatable"] = False
plistlib.dump(items, open(p, "wb"))' "$STAGE/$id.plist"
  run pkgbuild --root "$root" --component-plist "$STAGE/$id.plist" --install-location "/Library/Audio/Plug-Ins/$folder" \
    --identifier "audio.bitdepth.plugins.$id" --version "$VERSION" "$STAGE/components/$id.pkg"
  choices+=("$id ${title//_/ } $folder")
done

# The presets of the plugins that went in: Presets/<bundle>/ holds each
# one's <Vendor>/<Plugin>/ folders, merged into one root.
root="$STAGE/root-presets"
run mkdir -p "$root"
count=0
for d in "$SRC/Presets"/*/; do
  [[ -d $d ]] || continue
  wanted "$(basename "$d")" || continue
  run ditto "$d" "$root"
  count=$((count + 1))
done
if (( count )); then
  run pkgbuild --root "$root" --install-location /Library/Audio/Presets \
    --identifier audio.bitdepth.plugins.presets --version "$VERSION" "$STAGE/components/presets.pkg"
  choices+=("presets Presets Presets")
elif (( ! DRY_RUN )); then
  echo "note: no presets in $SRC/Presets: no Presets choice" >&2
fi
(( ${#choices[@]} )) || { echo "nothing to package in $SRC" >&2; exit 1; }

support="$STAGE/root-support"
run mkdir -p "$support"
run cp scripts/ship/uninstall-plugins.command "$support/Uninstall Bitdepth Plugins.command"
run chmod 755 "$support/Uninstall Bitdepth Plugins.command"
uninstall_notes | write "$support/Uninstall.txt"
run pkgbuild --root "$support" --install-location "/Library/Application Support/Bitdepth Plugins" \
  --identifier audio.bitdepth.plugins.support --version "$VERSION" "$STAGE/components/support.pkg"

run mkdir -p "$STAGE/resources"
uninstall_notes | write "$STAGE/resources/ReadMe.txt"
distribution | write "$STAGE/distribution.xml"
run productbuild --distribution "$STAGE/distribution.xml" --package-path "$STAGE/components" --resources "$STAGE/resources" \
  --sign "${STAVE_INSTALLER_IDENTITY:-<installer identity>}" --timestamp "$PKG"
echo "$PKG"
