#!/usr/bin/env bash
# Move ctrl:image/stave-ci's stable channel to DIGEST once ctrl has verified
# it: image.sync records the version from the registry's commit tag,
# image.verify boot-tests it on the least busy online container machine
# (the gates place on any of them; ci/image/verify_machine.py),
# image.promote moves the channel. The `promote` step of ci/image.yaml,
# whose run holds exactly those scopes.
#
#   DIGEST=sha256:… ci/image/promote.sh
set -euo pipefail

IMAGE=ctrl:image/stave-ci
MACHINE=$(ctrl list --kind machine -o json | python3 -I "$(dirname "$0")/verify_machine.py")
DIGEST=${DIGEST:?DIGEST names the version to promote}
[[ "$DIGEST" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "ci/image/promote.sh: $DIGEST is not a digest" >&2; exit 2; }
VERSION="ctrl:version/stave-ci@$DIGEST"

state() {
  ctrl get "$VERSION" 2>/dev/null |
    python3 -I -c 'import json,sys; print(json.load(sys.stdin)["status"]["state"]["state"])' 2>/dev/null
}
# wait SECONDS PREDICATE: until PREDICATE holds, or fail after SECONDS.
wait_for() {
  local deadline=$((SECONDS + $1))
  shift
  until "$@"; do
    ((SECONDS < deadline)) || return 1
    sleep 5
  done
}
recorded() { [[ -n "$(state)" ]]; }
tested() { local s; s=$(state); [[ "$s" == verified || "$s" == failed ]]; }

ctrl command "$IMAGE" sync >/dev/null
wait_for 300 recorded || { echo "ci/image/promote.sh: image.sync did not record $DIGEST" >&2; exit 1; }
if [[ "$(state)" != verified ]]; then
  ctrl command "$IMAGE" verify --input "{\"digest\":\"$DIGEST\",\"machine\":\"$MACHINE\"}" >/dev/null
  wait_for 1800 tested || { echo "ci/image/promote.sh: $DIGEST still $(state) after 30 minutes" >&2; exit 1; }
  [[ "$(state)" == verified ]] || { echo "ci/image/promote.sh: $DIGEST failed verification on $MACHINE" >&2; exit 1; }
fi
ctrl command "$IMAGE" promote --input "{\"channel\":\"stable\",\"digest\":\"$DIGEST\"}" >/dev/null
echo "$IMAGE stable -> $DIGEST"
