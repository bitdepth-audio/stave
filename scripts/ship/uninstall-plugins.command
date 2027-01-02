#!/bin/bash
# Uninstall Bitdepth Plugins: removes what the Bitdepth plugins installer
# (scripts/ship/plugins-pkg.sh) put on this Mac, and nothing else. It
# reads the installer's receipts (`pkgutil --files`), removes each plugin
# bundle and factory preset they name from the folder they were installed
# in (a preset folder only once it is empty, so presets you saved beside
# them stay), then forgets the receipts. Plugins Bloom copied into your own ~/Library/Audio/Plug-Ins
# are not touched. Double-click it, or run it in Terminal; it asks for an
# administrator password, as the installer did.
set -euo pipefail
ROOT=${BITDEPTH_UNINSTALL_ROOT:-/}
IDS=(audio.bitdepth.plugins.vst3 audio.bitdepth.plugins.clap audio.bitdepth.plugins.au audio.bitdepth.plugins.presets audio.bitdepth.plugins.support)
SUDO=()
if [[ $ROOT == / && $(id -u) != 0 ]]; then
  SUDO=(sudo)
fi

removed=0
for id in "${IDS[@]}"; do
  pkgutil --pkg-info "$id" >/dev/null 2>&1 || continue
  location=$(pkgutil --pkg-info "$id" | sed -n 's/^location: *//p')
  location=${location#/}
  if [[ $id == audio.bitdepth.plugins.presets ]]; then
    # Each preset file, then its folders deepest first, if empty.
    while IFS= read -r name; do
      path="${ROOT%/}/${location:+$location/}$name"
      if [[ -f $path ]]; then
        echo "remove $path"
        "${SUDO[@]}" rm -f "$path"
        removed=$((removed + 1))
      fi
    done < <(pkgutil --files "$id" | grep '\.vstpreset$')
    while IFS= read -r name; do
      "${SUDO[@]}" rmdir "${ROOT%/}/${location:+$location/}$name" 2>/dev/null || true
    done < <(pkgutil --files "$id" | grep -v '\.vstpreset$' | awk -F/ '{ print NF "\t" $0 }' | sort -rn | cut -f2-)
    "${SUDO[@]}" pkgutil --forget "$id" >/dev/null
    continue
  fi
  # The receipt lists every file; a bundle is removed whole, by its
  # top-level name.
  while IFS= read -r name; do
    [[ -n $name ]] || continue
    path="${ROOT%/}/${location:+$location/}$name"
    if [[ -e $path ]]; then
      echo "remove $path"
      "${SUDO[@]}" rm -rf "$path"
      removed=$((removed + 1))
    fi
  done < <(pkgutil --files "$id" | awk -F/ 'NF == 1 && $1 ~ /\.(vst3|clap|component|command|txt)$/')
  "${SUDO[@]}" pkgutil --forget "$id" >/dev/null
done
echo "removed $removed item(s); restart your DAWs"
