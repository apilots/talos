#!/usr/bin/env bash
set -euo pipefail

MULTI_COMPUTER_SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${MULTI_COMPUTER_SCRIPT_DIR}/../common.sh"

for command in cargo curl python3; do
  require_command "${command}"
done
python3 -c 'import yaml' || {
  echo 'CASE multi_computer_preflight FAIL install PyYAML'
  exit 1
}
case "${1:-}" in
  registration|lease_expiry|rpc_boundaries) ;;
  *)
    if ! has_real_llm_key; then
      echo 'CASE multi_computer_preflight FAIL real model provider key required in .env'
      exit 1
    fi
    ;;
esac

build_server_binary
build_connections_binary
export TALOS_CLOUD_SERVER_BIN="$(resolve_cloud_server_binary)"
python3 "${MULTI_COMPUTER_SCRIPT_DIR}/scenarios.py" "$1"
