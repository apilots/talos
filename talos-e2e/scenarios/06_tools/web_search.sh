#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3

require_e2e_llm_key "web_search_real_llm_precheck"

if is_e2e_mock_case; then
  if [[ "${1:-}" != "--with-local-fixture" ]]; then
    exec python3 "${SCRIPT_DIR}/../../scripts/mock_web_fixtures.py" \
      --mode web_search \
      --url-env TALOS_E2E_WEB_SEARCH_FIXTURE_URL -- bash "$0" --with-local-fixture "$@"
  fi
  shift
fi

if ! is_e2e_mock_case; then
  for key_name in \
    TALOS_WEB_SEARCH_FIRECRAWL_API_KEY \
    TALOS_WEB_SEARCH_TAVILY_API_KEY; do
    if [[ -z "${!key_name:-}" ]]; then
      echo "CASE web_search_provider_precheck FAIL missing ${key_name} in .env"
      exit 1
    fi
    echo "CASE web_search_provider_precheck PASS provider_key=${key_name}"
  done
fi

build_binaries
trap stop_server EXIT
base_config="${TALOS_TEST_CONFIG_TEMPLATE:-${REPO_ROOT}/conf/talos-dev.yaml}"
search_fixture_url=""
if is_e2e_mock_case; then
  search_fixture_url="${TALOS_E2E_WEB_SEARCH_FIXTURE_URL}"
fi

create_provider_config() {
  local provider="$1"
  local config_path
  config_path="$(scenario_report_path "talos-${provider}.yaml")"
  PROVIDER="${provider}" CONFIG_SOURCE="${base_config}" CONFIG_PATH="${config_path}" MOCK_FIXTURE_URL="${search_fixture_url}" python3 - <<'PY'
import os
from pathlib import Path
import yaml

source = Path(os.environ["CONFIG_SOURCE"])
target = Path(os.environ["CONFIG_PATH"])
provider = os.environ["PROVIDER"]
fixture_url = os.environ.get("MOCK_FIXTURE_URL", "")
cfg = yaml.safe_load(source.read_text(encoding="utf-8"))
web_search = cfg["agent"]["kernel"]["tools"]["web_search"]
web_search["provider"] = provider
if fixture_url:
    endpoints = {
        "firecrawl": f"{fixture_url}/firecrawl",
        "tavily": f"{fixture_url}/tavily",
        "brave": f"{fixture_url}/brave/res/v1/web/search",
    }
    for name, url in endpoints.items():
        web_search[name]["base_url"] = url
        web_search[name]["api_key"] = "mock-web-search-key"
target.write_text(yaml.safe_dump(cfg, sort_keys=False), encoding="utf-8")
PY
  printf '%s\n' "${config_path}"
}

run_provider() {
  local provider="$1"
  local query="$2"
  local expected_domain="$3"

  stop_server
  unset TALOS_HOME
  export TALOS_TEST_CONFIG_TEMPLATE
  TALOS_TEST_CONFIG_TEMPLATE="$(create_provider_config "${provider}")"
  start_server

  select_e2e_primary_model "web_search"

  local session_id
  prepare_scenario_session session_id "web_search_session_id" "provider=${provider}"

  local activate_input
  local activate_payload
  local activate_json
  activate_input="You must call tool 'ToolSearch' exactly once with query WebSearch to activate it. Do not call WebSearch in this turn. After the ToolSearch tool result is returned, respond with exactly WEB_SEARCH_ACTIVATED"
  activate_payload="$(build_payload "${activate_input}")"
  activate_json="$(send_message_response "${session_id}" "${activate_payload}" "activate-${provider}")"
  log_case_json "tool_web_search_activate_${provider}" "${activate_payload}" "${activate_json}"

  ACTIVATE_JSON="${activate_json}" python3 - <<'PY'
import json
import os

data = json.loads(os.environ["ACTIVATE_JSON"])
results = [item for item in data.get("output", []) if item.get("type") == "tool_result"]
assert results, "missing tool_result"
tool_names = [item.get("tool_name") for item in results]
assert "ToolSearch" in tool_names, tool_names
PY

  local search_input
  local search_payload
  local search_json
  local search_output
  search_input="You must call tool 'WebSearch' exactly once with query ${query}, allowed_domains ${expected_domain}, and limit 3. Do not call ToolSearch again. After the WebSearch tool result is returned, respond with exactly WEB_SEARCH_OK"
  search_payload="$(build_payload "${search_input}")"
  search_json="$(send_message_response "${session_id}" "${search_payload}" "search-${provider}")"
  log_case_json "tool_web_search_${provider}" "${search_payload}" "${search_json}"

  search_output="$(extract_output_text "${search_json}")"
  if [[ -z "${search_output}" || "${search_output}" == Error:* ]]; then
    echo "CASE tool_web_search FAIL provider=${provider} response=${search_json}"
    exit 1
  fi

  WEB_SEARCH_JSON="${search_json}" EXPECTED_DOMAIN="${expected_domain}" python3 - <<'PY'
import json
import os

data = json.loads(os.environ["WEB_SEARCH_JSON"])
results = [item for item in data.get("output", []) if item.get("type") == "tool_result"]
assert results, "missing tool_result"
tool_names = [item.get("tool_name") for item in results]
assert "WebSearch" in tool_names, tool_names
result = next(item for item in results if item.get("tool_name") == "WebSearch")
content_items = result.get("content") or []
assert content_items, "missing content payload"
references = [item for item in content_items if item.get("type") == "web_reference"]
assert references, content_items
expected_domain = os.environ["EXPECTED_DOMAIN"]
assert all(item.get("url") for item in references), references
assert all(item.get("title") for item in references), references
assert all(item.get("citation_id") for item in references), references
assert all(item.get("snippet") for item in references), references
assert all(item.get("source_domain", "").endswith(expected_domain) for item in references), references
assert [item.get("provider_rank") for item in references] == list(range(1, len(references) + 1)), references
PY

  echo "CASE tool_web_search PASS provider=${provider}"
  echo "DETAIL tool_web_search_${provider}_output=${search_output}"
}

run_provider "firecrawl" "site:firecrawl.dev Firecrawl Search API" "firecrawl.dev"
run_provider "tavily" "site:tavily.com Tavily Search API" "tavily.com"

if is_e2e_mock_case || [[ -n "${TALOS_WEB_SEARCH_BRAVE_API_KEY:-}" ]]; then
  run_provider "brave" "site:brave.com Brave Search API" "brave.com"
else
  echo "CASE tool_web_search SKIP provider=brave reason=missing_api_key"
fi
