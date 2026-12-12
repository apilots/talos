#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3
require_command mktemp

require_e2e_llm_key "memory_get_real_llm_precheck"

TEST_TALOS_HOME="$(make_e2e_temp_dir "talos-tool-memory-get-home")"
export TALOS_HOME="${TEST_TALOS_HOME}"

MEMORY_DATE="$(date '+%Y-%m-%d')"
MEMORY_MARKER="memory-get-marker-$(date '+%Y%m%d%H%M%S')-$$"

build_binaries
start_server
trap 'cleanup_server_home "${TEST_TALOS_HOME}"' EXIT

select_e2e_primary_model "memory_get"

create_memory_payload="$(build_memory_fixture_payload "${MEMORY_DATE}" "${MEMORY_MARKER}" "Memory get fixture")"
parse_response "$(request_json PUT "${GATEWAY_URL}/v1/memory/files/${MEMORY_DATE}" "${create_memory_payload}")"
status="${RESPONSE_STATUS}"
body="${RESPONSE_BODY}"
log_case_json "seed_memory_file_for_memory_get" "${create_memory_payload}" "${body}"
if [[ "${status}" != "200" ]]; then
  echo "CASE seed_memory_file_for_memory_get FAIL status=${status} body=${body}"
  exit 1
fi
echo "CASE seed_memory_file_for_memory_get PASS status=${status}"

memory_search_json="$(curl -sS "${GATEWAY_URL}/v1/memory/search?query=${MEMORY_MARKER}&limit=1")"
memory_id="$(MEMORY_SEARCH_JSON="${memory_search_json}" python3 - <<'PY'
import json
import os

raw = json.loads(os.environ["MEMORY_SEARCH_JSON"])
if not (isinstance(raw, dict) and raw.get("status") == "success" and isinstance(raw.get("data"), dict)):
    raise SystemExit("memory search response must be ApiResponse success envelope")
raw = raw["data"]
data = raw.get("data", [])
print(data[0].get("memoryId", "") if data else "")
PY
)"
if [[ -z "${memory_id}" ]]; then
  echo "CASE seed_memory_search_for_memory_get FAIL response=${memory_search_json}"
  exit 1
fi
echo "CASE seed_memory_search_for_memory_get PASS memory_id=${memory_id}"

prepare_scenario_session session_id "memory_get_session_id"

memory_get_input="You must call tool 'MemoryGet' exactly once with memoryId ${memory_id}. After the tool call, respond with exactly MEMORY_GET_OK:${MEMORY_MARKER}"
memory_get_payload="$(build_payload "${memory_get_input}")"
memory_get_json="$(send_message_response "${session_id}" "${memory_get_payload}" "memory_get")"
log_case_json "tool_memory_get" "${memory_get_payload}" "${memory_get_json}"

check_tool_output memory_get_output "tool_memory_get" "${memory_get_json}" "MEMORY_GET_OK:${MEMORY_MARKER}" missing_marker

tool_result_check="$(MEMORY_GET_JSON="${memory_get_json}" MEMORY_ID="${memory_id}" MEMORY_MARKER="${MEMORY_MARKER}" python3 - <<'PY'
import json
import os

data = json.loads(os.environ["MEMORY_GET_JSON"])
calls = [item for item in data.get("output", []) if item.get("type") == "tool_call"]
results = [item for item in data.get("output", []) if item.get("type") == "tool_result"]
call = calls[0] if calls else {}
result = results[0] if results else {}
content = json.dumps(result.get("content", []), ensure_ascii=False)
valid = (
    len(calls) == 1
    and len(results) == 1
    and call.get("name") == "MemoryGet"
    and call.get("arguments", {}).get("memoryId") == os.environ["MEMORY_ID"]
    and result.get("tool_name") == "MemoryGet"
    and result.get("is_error") is False
    and os.environ["MEMORY_MARKER"] in content
)
print("ok" if valid else "invalid")
PY
)"
if [[ "${tool_result_check}" != "ok" ]]; then
  echo "CASE tool_memory_get FAIL invalid_tool_result response=${memory_get_json}"
  exit 1
fi

echo "CASE tool_memory_get PASS"
echo "DETAIL tool_memory_get_output=${memory_get_output}"
