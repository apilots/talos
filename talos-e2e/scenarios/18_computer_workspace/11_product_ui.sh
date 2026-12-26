#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
source "${SCRIPT_DIR}/../../scripts/common.sh"
export TALOS_E2E_CADDY_BIN="${TALOS_E2E_CADDY_BIN:-caddy}"
export TALOS_E2E_CHROME_BIN="${TALOS_E2E_CHROME_BIN:-/Applications/Google Chrome.app/Contents/MacOS/Google Chrome}"
for command in node pnpm openssl python3 "${TALOS_E2E_CADDY_BIN}" "${TALOS_E2E_CHROME_BIN}"; do require_command "${command}"; done
if ! is_e2e_mock_case; then
  has_real_llm_key || { echo 'CASE ui_preflight FAIL real model key required'; exit 1; }
fi
build_server_binary
build_connections_binary
if [[ "${TALOS_E2E_CONTRACT_AUTH:-0}" != "1" ]]; then
  export TALOS_CLOUD_SERVER_BIN="$(resolve_cloud_server_binary)"
fi
export TALOS_SCENARIO_REPORT_DIR="${SCENARIO_REPORT_DIR}"
python3 "${SCRIPT_DIR}/../../scripts/computer_workspace/ui.py"
