#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3
require_command mktemp

require_e2e_llm_key "edit_real_llm_precheck"

TEST_TALOS_HOME="$(make_e2e_temp_dir "talos-tool-edit-home")"
export TALOS_HOME="${TEST_TALOS_HOME}"

WORKSPACE_DIR="${TALOS_HOME}/workspace-talos/anonymous"
FIXTURE_DIR="${WORKSPACE_DIR}/notes"
FIXTURE_FILE="${FIXTURE_DIR}/edit_target.txt"
OLD_MARKER="old-marker-$(date '+%Y%m%d%H%M%S')-$$"
NEW_MARKER="new-marker-$(date '+%Y%m%d%H%M%S')-$$"
mkdir -p "${FIXTURE_DIR}"
cat > "${FIXTURE_FILE}" <<EOF
before
${OLD_MARKER}
after
EOF

build_binaries
start_server
trap 'cleanup_server_home "${TEST_TALOS_HOME}"' EXIT

select_e2e_primary_model "edit"

prepare_scenario_session session_id "edit_session_id"

edit_input="You must first call Read on notes/edit_target.txt, then call Edit exactly once on notes/edit_target.txt replacing ${OLD_MARKER} with ${NEW_MARKER}. After the tool call, respond with exactly EDIT_OK:${NEW_MARKER}"
edit_payload="$(build_payload "${edit_input}")"
edit_json="$(send_message_response "${session_id}" "${edit_payload}" "edit")"
log_case_json "tool_edit" "${edit_payload}" "${edit_json}"

check_tool_output edit_output "tool_edit" "${edit_json}" "EDIT_OK:${NEW_MARKER}" missing_marker

tool_result_tool="$(python3 -c 'import json,sys; d=json.load(sys.stdin); results=[i.get("tool_name","") for i in d.get("output", []) if i.get("type")=="tool_result"]; print(",".join(results))' <<< "${edit_json}")"
if ! echo "${tool_result_tool}" | grep -Fq "Edit"; then
  echo "CASE tool_edit FAIL missing_edit_tool result=${tool_result_tool}"
  exit 1
fi

if ! grep -Fq "${NEW_MARKER}" "${FIXTURE_FILE}"; then
  echo "CASE tool_edit FAIL file_not_updated path=${FIXTURE_FILE}"
  exit 1
fi
if grep -Fq "${OLD_MARKER}" "${FIXTURE_FILE}"; then
  echo "CASE tool_edit FAIL old_marker_still_present path=${FIXTURE_FILE}"
  exit 1
fi

echo "CASE tool_edit PASS"
echo "DETAIL tool_edit_output=${edit_output}"
