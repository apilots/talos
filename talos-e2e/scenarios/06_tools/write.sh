#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3
require_command mktemp

require_e2e_llm_key "write_real_llm_precheck"

TEST_TALOS_HOME="$(make_e2e_temp_dir "talos-tool-write-home")"
export TALOS_HOME="${TEST_TALOS_HOME}"

WORKSPACE_DIR="${TALOS_HOME}/workspace-talos/anonymous"
FIXTURE_DIR="${WORKSPACE_DIR}/notes"
FIXTURE_FILE="${FIXTURE_DIR}/write_target.txt"
WRITE_MARKER="write-marker-$(date '+%Y%m%d%H%M%S')-$$"
mkdir -p "${FIXTURE_DIR}"

build_binaries
start_server
trap 'cleanup_server_home "${TEST_TALOS_HOME}"' EXIT

select_e2e_primary_model "write"

prepare_scenario_session session_id "write_session_id"

write_input="You must call tool 'Write' exactly once to create notes/write_target.txt with content ${WRITE_MARKER}. After the tool call, respond with exactly WRITE_OK:${WRITE_MARKER}"
write_payload="$(build_payload "${write_input}")"
write_json="$(send_message_response "${session_id}" "${write_payload}" "write")"
log_case_json "tool_write" "${write_payload}" "${write_json}"

check_tool_output write_output "tool_write" "${write_json}" "WRITE_OK:${WRITE_MARKER}" missing_marker

tool_result_tool="$(WRITE_JSON="${write_json}" python3 - <<'PY'
import json
import os

data = json.loads(os.environ["WRITE_JSON"])
results = [item for item in data.get("output", []) if item.get("type") == "tool_result"]
names = [item.get("tool_name", "") for item in results]
print(",".join(names))
PY
)"
if ! echo "${tool_result_tool}" | grep -Fq "Write"; then
  echo "CASE tool_write FAIL unexpected_tool result=${tool_result_tool}"
  exit 1
fi

if [[ ! -f "${FIXTURE_FILE}" ]]; then
  echo "CASE tool_write FAIL file_missing path=${FIXTURE_FILE}"
  exit 1
fi
if ! grep -Fq "${WRITE_MARKER}" "${FIXTURE_FILE}"; then
  echo "CASE tool_write FAIL marker_missing path=${FIXTURE_FILE}"
  exit 1
fi

echo "CASE tool_write PASS"
echo "DETAIL tool_write_output=${write_output}"
