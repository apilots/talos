#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../common.sh"
for command in cargo curl openssl python3 lsof; do require_command "${command}"; done
python3 -c 'import yaml'
if ! is_e2e_mock_case && ! has_real_llm_key; then
  echo 'CASE outbound_preflight FAIL real model provider key required in .env' >&2
  exit 1
fi
if [[ "$1" == "oauth" ]]; then
  export TALOS_E2E_CADDY_BIN="${TALOS_E2E_CADDY_BIN:-caddy}"
  require_command "${TALOS_E2E_CADDY_BIN}"
fi
build_server_binary
build_connections_binary
if [[ "${TALOS_E2E_CONTRACT_AUTH:-0}" != "1" ]]; then
  export TALOS_CLOUD_SERVER_BIN="$(resolve_cloud_server_binary)"
fi
python3 "${SCRIPT_DIR}/execution.py" "$1"
