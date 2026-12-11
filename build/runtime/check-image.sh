#!/usr/bin/env bash
set -euo pipefail

target=${1:?expected runtime or preview-apt}
architecture=${2:?expected amd64 or arm64}
image=${3:?expected a local image}
root="$(cd "$(dirname "$0")/../.." && pwd)"
platform="linux/$architecture"
test "$(docker image inspect "$image" --format '{{.Architecture}}')" = "$architecture"

case "$target" in
  runtime)
    docker run --rm --network none --platform "$platform" --user talos \
        --volume "$root/build/runtime/verify.sh:/verify.sh:ro" \
        --volume "$root/talos-e2e/fixtures/resource-preview:/fixtures:ro" \
        "$image" bash /verify.sh /fixtures
    ;;
  preview-apt)
    cache=$(mktemp -d)
    container=$(docker create --platform "$platform" "$image" /unused)
    trap 'docker rm "$container" >/dev/null; rm -rf "$cache"' EXIT
    docker cp "$container:/preview-apt/." "$cache/"
    ubuntu=$(sed -n 's/^ARG RUNTIME_IMAGE=//p' "$root/build/runtime/Dockerfile")
    digest=$(docker buildx imagetools inspect "$ubuntu" --raw | jq -er --arg arch "$architecture" \
        '.manifests[] | select(.platform.os == "linux" and .platform.architecture == $arch) | .digest')
    docker run --rm --network none --platform "$platform" \
        --volume "$root/.github:/repo/.github:ro" --volume "$cache:/cache" "${ubuntu%@*}@$digest" \
        bash -ec '
            bash /repo/.github/scripts/ci_preview_apt.sh install /cache
            command -v soffice bwrap caddy xvfb-run
            dpkg-query -W libreoffice-writer libreoffice-calc libreoffice-impress fonts-noto-cjk
        '
    ;;
  *)
    echo "Unsupported runtime image target: $target" >&2
    exit 2
    ;;
esac
