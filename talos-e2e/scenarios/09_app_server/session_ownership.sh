#!/usr/bin/env bash
set -euo pipefail
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
binary="${TALOS_E2E_APP_SERVER_BIN:-}"
if [[ -z "$binary" ]]; then
  binary="$(cd "${SCRIPT_DIR}/../../../talos-rs" &&
    cargo build --locked -p app-server --bin app-server >&2 &&
    cargo metadata --locked --no-deps --format-version 1 |
      python3 -c 'import json, sys; print(json.load(sys.stdin)["target_directory"] + "/debug/app-server")')"
fi
exec python3 -B "${SCRIPT_DIR}/../../scripts/session_ownership.py" "$binary"
