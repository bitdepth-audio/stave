#!/usr/bin/env bash
# Build ci/image/Dockerfile with the machine's BuildKit and push it to
# ctrl:image/stave-ci's repository, tagged with this commit (what
# image.sync catalogs) and its build inputs. The `build` step of
# ci/image.yaml: a registryPush run on stave-image-1, which ctrl lends the
# image's scoped push login (ctrl's fleet/registry/stave-connection.yaml)
# at a commit on main. Writes `digest=<sha256:…>` to $CTRL_OUTPUT.
#
# The context is exactly what the recipe copies, so BuildKit's cache
# rebuilds only when a pin (ci/tools.sh, rust-toolchain.toml), the recipe
# or the session image's digest changes.
set -euo pipefail

REGISTRY=box.tail44c8d6.ts.net:8080
REPO="$REGISTRY/cmd-ctrl/image/stave-ci"
cd "$(dirname "$0")/../.."
COMMIT=$(git rev-parse HEAD)

work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
mkdir -p "$work/context/ci" "$work/docker"
cp ci/tools.sh "$work/context/ci/tools.sh"
cp rust-toolchain.toml "$work/context/rust-toolchain.toml"
inputs=$(cat ci/image/Dockerfile ci/tools.sh rust-toolchain.toml | sha256sum | cut -d' ' -f1)
# The lent login reaches buildctl through ctrl's credential helper.
printf '{"credHelpers":{"%s":"ctrl"}}\n' "$REGISTRY" > "$work/docker/config.json"

DOCKER_CONFIG="$work/docker" buildctl --addr unix:///var/lib/buildkitd.sock build \
  --progress plain --frontend dockerfile.v0 \
  --local context="$work/context" --local dockerfile=ci/image \
  --opt platform=linux/amd64 --opt build-arg:SOURCE_DATE_EPOCH=0 \
  --output "type=image,\"name=$REPO:$COMMIT,$REPO:inputs-$inputs\",push=true,oci-mediatypes=true,compression=gzip,rewrite-timestamp=true" \
  --metadata-file "$work/metadata.json"

digest=$(python3 -I -c 'import json,sys; print(json.load(open(sys.argv[1]))["containerimage.digest"])' "$work/metadata.json")
[[ "$digest" =~ ^sha256:[0-9a-f]{64}$ ]] || { echo "ci/image/build.sh: BuildKit returned no image digest" >&2; exit 1; }
echo "ctrl:image/stave-ci $digest ($COMMIT, inputs-$inputs)"
echo "digest=$digest" >> "${CTRL_OUTPUT:?CTRL_OUTPUT names the step outputs file}"
