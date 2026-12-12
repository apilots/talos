#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command pnpm
require_command cargo

require_e2e_llm_key "desktop_user_action_real_llm_precheck"

(
  cd "${TALOS_APP_DIR}"
  TALOS_DESKTOP_SMOKE_INTERACTION=1 pnpm --filter talos-desktop smoke
)
