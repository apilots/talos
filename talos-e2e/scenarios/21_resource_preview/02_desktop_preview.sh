#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"
export TALOS_SCENARIO_REPORT_DIR="${SCENARIO_REPORT_DIR}"
export TALOS_E2E_CADDY_BIN="${TALOS_E2E_CADDY_BIN:-caddy}"
for command in soffice cargo git node pnpm openssl python3 "${TALOS_E2E_CADDY_BIN}"; do require_command "${command}"; done
python3 -c 'import yaml, playwright'
build_server_binary
build_connections_binary
build_cli_binary
prepare_binary TALOS_E2E_APP_SERVER_BIN app-server app-server
pnpm --dir "${TALOS_APP_DIR}/desktop" build:main
python3 "${TALOS_E2E_DIR}/scripts/resource_preview/desktop.py"
