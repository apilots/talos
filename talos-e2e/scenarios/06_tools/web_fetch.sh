#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3

require_e2e_llm_key "web_fetch_real_llm_precheck"

if is_e2e_mock_case; then
  if [[ "${1:-}" != "--with-local-fixture" ]]; then
    exec python3 "${SCRIPT_DIR}/../../scripts/mock_web_fixtures.py" \
      --mode web_fetch \
      --url-env TALOS_E2E_WEB_FETCH_FIXTURE_URL -- bash "$0" --with-local-fixture "$@"
  fi
  shift
fi

build_binaries
start_server
trap stop_server EXIT

fetch_url="https://example.com"
if is_e2e_mock_case; then
  fetch_url="${TALOS_E2E_WEB_FETCH_FIXTURE_URL}"
fi

select_e2e_primary_model "web_fetch"

prepare_scenario_session session_id "web_fetch_session_id"

fetch_input="You must call tool 'WebFetch' exactly once with url ${fetch_url} and max_chars 1500. After the tool call, respond with exactly WEB_FETCH_OK:Example Domain"
fetch_payload="$(build_payload "${fetch_input}")"
fetch_json="$(send_message_response "${session_id}" "${fetch_payload}" "fetch")"
log_case_json "tool_web_fetch" "${fetch_payload}" "${fetch_json}"

check_tool_output fetch_output "tool_web_fetch" "${fetch_json}" "WEB_FETCH_OK:Example Domain" missing_title

WEB_FETCH_JSON="${fetch_json}" python3 - <<'PY'
import json
import os

data = json.loads(os.environ["WEB_FETCH_JSON"])
results = [item for item in data.get("output", []) if item.get("type") == "tool_result"]
assert results, "missing tool_result"
result = results[0]
assert result.get("tool_name") == "WebFetch", result.get("tool_name")
content_items = result.get("content") or []
assert content_items, "missing content payload"
reference = content_items[0]
assert reference.get("type") == "web_reference", reference
assert reference.get("title") == "Example Domain", reference
assert "example.com" in (reference.get("url") or ""), reference
text_items = [item for item in content_items if item.get("type") == "text"]
assert text_items and text_items[0].get("text"), content_items
PY

echo "CASE tool_web_fetch PASS"
echo "DETAIL tool_web_fetch_output=${fetch_output}"
