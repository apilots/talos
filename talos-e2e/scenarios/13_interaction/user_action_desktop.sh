#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command pnpm
require_command cargo

require_e2e_llm_key "desktop_user_action_real_llm_precheck"

prepare_binary TALOS_E2E_APP_SERVER_BIN app-server app-server
export TALOS_APP_SERVER_BIN="${TALOS_E2E_APP_SERVER_BIN}"

if is_e2e_mock_case; then
  prepare_talos_home
  export TALOS_TEST_CONFIG_TEMPLATE="${TALOS_HOME}/conf/talos.yaml"
fi

(
  cd "${TALOS_APP_DIR}"
  pnpm --filter talos-desktop build
  TALOS_DESKTOP_SMOKE_INTERACTION=1 pnpm --filter talos-desktop exec node scripts/desktop-smoke.mjs
)
