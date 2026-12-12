#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3
require_command mktemp

require_e2e_llm_key "read_real_llm_precheck"

TEST_TALOS_HOME="$(make_e2e_temp_dir "talos-tool-read-home")"
export TALOS_HOME="${TEST_TALOS_HOME}"

WORKSPACE_DIR="${TALOS_HOME}/workspace-talos/anonymous"
FIXTURE_DIR="${WORKSPACE_DIR}/notes"
FIXTURE_FILE="${FIXTURE_DIR}/read_target.txt"
READ_MARKER="read-marker-$(date '+%Y%m%d%H%M%S')-$$"
mkdir -p "${FIXTURE_DIR}"
cat > "${FIXTURE_FILE}" <<EOF
This is a read fixture.
${READ_MARKER}
EOF

build_binaries
start_server
trap 'cleanup_server_home "${TEST_TALOS_HOME}"' EXIT

select_e2e_primary_model "read"

prepare_scenario_session session_id "read_session_id"

read_input="You must call tool 'Read' exactly once with path notes/read_target.txt. After the tool call, respond with exactly READ_OK:${READ_MARKER}"
read_payload="$(build_payload "${read_input}")"
read_json="$(send_message_response "${session_id}" "${read_payload}" "read")"
log_case_json "tool_read" "${read_payload}" "${read_json}"

check_tool_output read_output "tool_read" "${read_json}" "READ_OK:${READ_MARKER}" missing_marker

tool_call_name="$(python3 -c 'import json,sys; d=json.load(sys.stdin); calls=[i for i in d.get("output", []) if i.get("type")=="tool_call"]; print(calls[0].get("name","") if calls else "")' <<< "${read_json}")"
tool_result_tool="$(python3 -c 'import json,sys; d=json.load(sys.stdin); results=[i for i in d.get("output", []) if i.get("type")=="tool_result"]; print(results[0].get("tool_name","") if results else "")' <<< "${read_json}")"
if [[ "${tool_call_name}" != "Read" || "${tool_result_tool}" != "Read" ]]; then
  echo "CASE tool_read FAIL unexpected_tool call=${tool_call_name} result=${tool_result_tool}"
  exit 1
fi

echo "CASE tool_read PASS"
echo "DETAIL tool_read_output=${read_output}"
