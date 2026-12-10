#!/usr/bin/env bash
# Install (or reinstall) the perf watcher as a launchd agent of the user
# running this, on the reference Mac: no sudo. The script it runs is a copy
# under ~/reduce/watch/bin, so the watcher does not depend on this checkout.
#   scripts/watch/install.sh            # install and load
#   scripts/watch/install.sh --remove   # unload and delete
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
LABEL=com.bitdepth.stave-perf-watch
PLIST="$HOME/Library/LaunchAgents/$LABEL.plist"
BIN="$HOME/reduce/watch/bin"
launchctl bootout "gui/$(id -u)/$LABEL" 2>/dev/null || true
if [[ "${1:-}" == --remove ]]; then
  rm -f "$PLIST"
  echo "removed $LABEL"
  exit 0
fi
mkdir -p "$BIN" "$HOME/Library/LaunchAgents"
cp "$HERE/nightly.sh" "$HERE/issues.py" "$BIN/"
slots=""
for h in 1 2 3 4 5; do
  for m in 0 30; do
    slots+="    <dict><key>Hour</key><integer>$h</integer><key>Minute</key><integer>$m</integer></dict>"$'\n'
  done
done
awk -v home="$HOME" -v script="$BIN/nightly.sh" -v slots="${slots%$'\n'}" '
  /@SLOTS@/ { print slots; next }
  { gsub("@HOME@", home); gsub("@SCRIPT@", script); print }
' "$HERE/$LABEL.plist" > "$PLIST"
plutil -lint "$PLIST" >/dev/null
launchctl bootstrap "gui/$(id -u)" "$PLIST"
echo "installed $LABEL: $PLIST runs $BIN/nightly.sh"
