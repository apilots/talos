#!/usr/bin/env bash
# Render only. No registry access or container lifecycle operations.
set -euo pipefail
cd "$(dirname "$0")"
image="$(docker compose config --images)"
[[ "$image" =~ ^ghcr\.io/apilots/talos-connections@sha256:[0-9a-f]{64}$ ]] || {
  echo 'Expected the Connections image pinned by a full sha256 digest.' >&2
  exit 1
}
printf '%s\n' "$image"
