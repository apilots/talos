#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

if [[ "${TALOS_E2E_CASE_ID:-}" != "09_app_server/sdk_stdio" ]]; then
  echo "Run just e2e-case 09_app_server/sdk_stdio to prepare the isolated test environment." >&2
  exit 1
fi
unset TALOS_HOME
prepare_binary TALOS_E2E_APP_SERVER_BIN app-server app-server
prepare_talos_home
exec pnpm --dir "${TALOS_APP_DIR}" --filter @talos/sdk-app-server exec vitest run src/stdio.integration.test.ts
