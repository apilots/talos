#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3

require_e2e_llm_key "todo_write_real_llm_precheck"

TODO_ID="todo-case-$(date '+%Y%m%d%H%M%S')-$$"

build_binaries
start_server
trap stop_server EXIT

select_e2e_primary_model "todo_write"

prepare_scenario_session session_id "todo_write_session_id"

todo_input="You must call tool 'TodoWrite' exactly once with a todo item id ${TODO_ID}, content placeholder test todo only, status in_progress. After the tool call, respond with exactly TODO_WRITE_OK:${TODO_ID}"
todo_payload="$(build_payload "${todo_input}")"
todo_json="$(send_message_response "${session_id}" "${todo_payload}" "todo")"
log_case_json "tool_todo_write" "${todo_payload}" "${todo_json}"

check_tool_output todo_output "tool_todo_write" "${todo_json}"
TODO_JSON="${todo_json}" TODO_ID="${TODO_ID}" python3 - <<'PY'
import json
import os

data = json.loads(os.environ["TODO_JSON"])
todo_id = os.environ["TODO_ID"]
tool_calls = [item for item in data.get("output", []) if item.get("type") == "tool_call"]
assert tool_calls, "missing tool_call"
call = tool_calls[0]
assert call.get("name") == "TodoWrite", call.get("name")
todos = (call.get("arguments") or {}).get("todos") or []
assert todos, "missing tool_call todos"
assert todos[0].get("id") == todo_id, todos[0]
assert todos[0].get("status") == "in_progress", todos[0]
results = [item for item in data.get("output", []) if item.get("type") == "tool_result"]
assert results, "missing tool_result"
result = results[0]
assert result.get("tool_name") == "TodoWrite", result.get("tool_name")
content_items = result.get("content") or []
assert content_items, "missing content payload"
item = content_items[0]
assert item.get("type") == "json", item
value = item.get("value") or {}
items = value.get("items") or []
assert items, "missing todo items"
first = items[0]
assert first.get("status") == "in_progress", first
assert first.get("id") == todo_id, first
PY

echo "CASE tool_todo_write PASS"
echo "DETAIL tool_todo_write_output=${todo_output}"
