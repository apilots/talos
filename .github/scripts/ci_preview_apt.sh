#!/usr/bin/env bash
set -euo pipefail

mode=${1:?expected download or install}
cache_dir=${2:?expected a cache directory}
root="$(cd "$(dirname "$0")/../.." && pwd)"
mkdir -p "$cache_dir"

if [[ "$mode" == download ]]; then
  image=$(sed -n 's/^CI_PREVIEW_APT_IMAGE=//p' "$root/.github/preview-apt-base.env")
  if [[ ! "$image" =~ ^ghcr\.io/apilots/talos-sandbox-base:preview-apt-v[0-9]+\.[0-9]+\.[0-9]+@sha256:[0-9a-f]{64}$ ]]; then
    echo "Preview apt image must be pinned to a version and digest." >&2
    exit 2
  fi
  docker pull "$image"
  container=$(docker create "$image" /unused)
  trap 'docker rm "$container" >/dev/null' EXIT
  docker cp "$container:/preview-apt/." "$cache_dir/"
elif [[ "$mode" != install ]]; then
  echo "Unknown preview apt mode: $mode" >&2
  exit 2
fi

cmp "$cache_dir/preview-office.lock" "$root/.github/scripts/preview-office.lock"
cmp "$cache_dir/preview-system-packages.txt" "$root/.github/scripts/preview-system-packages.txt"
if [[ "$mode" == download ]]; then exit 0; fi

mapfile -t office < "$cache_dir/preview-office.lock"
mapfile -t packages < "$cache_dir/preview-system-packages.txt"
install=(install -y --no-install-recommends "${office[@]:1}" "${packages[@]}")
export DEBIAN_FRONTEND=noninteractive
apt=(apt-get)
if (( EUID != 0 )); then
  apt=(sudo --preserve-env=DEBIAN_FRONTEND "${apt[@]}")
fi
apt+=(
  -o "Dir::Etc::SourceList=$cache_dir/ubuntu.sources"
  -o Dir::Etc::SourceParts=-
  -o "Dir::State::lists=$cache_dir/lists"
  -o "Dir::Cache::archives=$cache_dir/archives"
  -o Acquire::Languages=none
  -o Acquire::Retries=2
  -o Acquire::https::Timeout=30
)
if ! "${apt[@]}" --download-only "${install[@]}"; then
  echo "Could not complete the package archive using the cached lists. Refreshing the Ubuntu package lists."
  "${apt[@]}" update --error-on=any
  "${apt[@]}" --download-only "${install[@]}"
fi
"${apt[@]}" --no-download "${install[@]}"
echo "Preview apt installation completed in ${SECONDS}s"
