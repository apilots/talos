#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"
build_binaries
prepare_binary TALOS_E2E_APP_SERVER_BIN app-server app-server
prepare_talos_home
python3 "${TALOS_E2E_DIR}/scripts/gateway_attachment.py"
