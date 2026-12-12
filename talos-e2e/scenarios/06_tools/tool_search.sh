#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3

require_e2e_llm_key "tool_search_real_llm_precheck"

build_binaries
start_server
trap stop_server EXIT

select_e2e_primary_model "tool_search"

prepare_scenario_session session_id "tool_search_session_id"

search_input="You must call tool 'ToolSearch' exactly once with query WebSearch. After the tool call, respond with exactly TOOL_SEARCH_OK"
search_payload="$(build_payload "${search_input}")"
search_json="$(send_message_response "${session_id}" "${search_payload}" "search")"
log_case_json "tool_search" "${search_payload}" "${search_json}"

check_tool_output search_output "tool_search" "${search_json}" "TOOL_SEARCH_OK" missing_ack

TOOL_SEARCH_JSON="${search_json}" python3 - <<'PY'
import json
import os

data = json.loads(os.environ["TOOL_SEARCH_JSON"])
results = [item for item in data.get("output", []) if item.get("type") == "tool_result"]
assert results, "missing tool_result"
result = results[0]
assert result.get("tool_name") == "ToolSearch", result.get("tool_name")
content_items = result.get("content") or []
assert content_items, "missing content payload"
item = content_items[0]
assert item.get("type") == "json", item
content = item.get("value") or {}
matches = content.get("matches") or []
assert matches, "missing matches"
assert any(item.get("public_name") == "WebSearch" for item in matches), matches
PY

echo "CASE tool_search PASS"
echo "DETAIL tool_search_output=${search_output}"
