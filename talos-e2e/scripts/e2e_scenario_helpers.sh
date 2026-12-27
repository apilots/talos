#!/usr/bin/env bash
# Shared HTTP/session/model scenario helpers sourced by talos-e2e/scripts/common.sh.

require_e2e_llm_key() {
  local case_name="$1"
  if is_e2e_mock_case; then
    echo "CASE ${case_name} PASS model_mode=mock"
    return 0
  fi
  if ! has_real_llm_key; then
    echo "CASE ${case_name} FAIL missing provider key in .env"
    return 1
  fi
  echo "CASE ${case_name} PASS key_detected=true"
}

cleanup_server_home() {
  stop_server
  cleanup_e2e_temp_dir "$1"
}

select_e2e_primary_model() {
  local case_prefix="${1:-}"
  local preferred="${2:-${TALOS_E2E_PREFERRED_MODELS:-deepseek-flash}}"
  local models_json primary_model primary_provider

  models_json="$(curl -sS "${GATEWAY_URL}/v1/models")"
  primary_model="$(TALOS_E2E_PREFERRED_MODELS="${preferred}" select_e2e_model_from_json "${models_json}")"
  primary_provider="$(select_e2e_model_provider_from_json "${models_json}" "${primary_model}")"
  if [[ -z "${primary_model}" || -z "${primary_provider}" ]]; then
    echo "CASE ${case_prefix:+${case_prefix}_}select_model FAIL models=${models_json}"
    exit 1
  fi
  export PRIMARY_MODEL="${primary_model}"
  export PRIMARY_PROVIDER="${primary_provider}"
  echo "CASE ${case_prefix:+${case_prefix}_}select_model PASS model=${primary_model}"
}

build_session_start_defaults() {
  local current_directory="${1:-}"
  CURRENT_DIRECTORY="${current_directory}" python3 - <<'PY'
import json
import os

payload = {
    "providerKind": "kernel",
    "modelSelection": {
        "modelRef": {
            "provider": os.environ["PRIMARY_PROVIDER"],
            "id": os.environ["PRIMARY_MODEL"],
        },
        "reasoningEffort": None,
    },
}
cwd = os.environ.get("CURRENT_DIRECTORY", "")
if cwd:
    payload["currentDirectory"] = cwd
print(json.dumps(payload, ensure_ascii=False))
PY
}

# Set the caller's session variable and keep case diagnostics on stdout.
prepare_scenario_session() {
  local output_var="$1" case_name="$2" detail="${3:+ $3}"
  local fixture_id fixture_defaults fixture_json

  fixture_defaults="$(build_session_start_defaults)" || return
  fixture_id="$(new_session_id)" || return
  remember_session_start_defaults "${fixture_id}" "${fixture_defaults}" || return
  fixture_json="{\"id\":\"${fixture_id}\"}"
  fixture_id="$(session_id_from_json "${fixture_json}")" || return
  if [[ -z "${fixture_id}" ]]; then
    echo "CASE ${case_name} FAIL${detail} response=${fixture_json}"
    return 1
  fi
  printf -v "${output_var}" '%s' "${fixture_id}"
  echo "CASE ${case_name} PASS${detail} session_id=${fixture_id}"
}

build_payload() {
  local input_text="$1"
  INPUT_TEXT="${input_text}" python3 - <<'PY'
import json
import os

payload = {
    "input": {"content": [{"type": "text", "text": os.environ["INPUT_TEXT"]}]},
}
print(json.dumps(payload, ensure_ascii=False))
PY
}

extract_output_text() {
  local response_json="$1"
  RESPONSE_JSON="${response_json}" python3 - <<'PY'
import json
import os

raw = os.environ.get("RESPONSE_JSON", "")
try:
    data = json.loads(raw)
except Exception:
    print("")
    raise SystemExit(0)

for item in data.get("output", []):
    if item.get("type") == "output_text":
        print(item.get("text", ""))
        raise SystemExit(0)
print(data.get("output_text", ""))
PY
}

# Assign the caller's output variable while keeping failure diagnostics on stdout.
check_tool_output() {
  local output_var="$1" case_name="$2" response_json="$3"
  local checked_output

  checked_output="$(extract_output_text "$response_json")" || return $?
  if [[ -z "$checked_output" || "$checked_output" == Error:* ]]; then
    echo "CASE ${case_name} FAIL response=${response_json}"
    return 1
  fi
  if [[ $# -eq 5 ]] && ! echo "$checked_output" | grep -Fq "$4"; then
    echo "CASE ${case_name} FAIL $5 output=${checked_output}"
    return 1
  fi
  printf -v "$output_var" '%s' "$checked_output"
}

request_json() {
  local method="$1"
  local url="$2"
  local body="${3:-}"
  local response_file status

  response_file="$(mktemp "${TMPDIR:-/tmp}/talos-integration-response.XXXXXX")"
  if [[ -n "${body}" ]]; then
    status="$(curl -sS -o "${response_file}" -w "%{http_code}" \
      -X "${method}" "${url}" \
      -H "Content-Type: application/json" \
      -d "${body}")"
  else
    status="$(curl -sS -o "${response_file}" -w "%{http_code}" \
      -X "${method}" "${url}")"
  fi
  cat "${response_file}"
  rm -f "${response_file}"
  printf '\nHTTP_STATUS:%s' "${status}"
}

parse_response() {
  local raw="$1"
  RESPONSE_STATUS="${raw##*HTTP_STATUS:}"
  RESPONSE_BODY="${raw%HTTP_STATUS:*}"
}

run_e2e_cli() {
  "${cli}" "$@" 2>&1
}

prepare_e2e_cli_model() {
  require_command "${TALOS_E2E_CLI_BIN:-${TALOS_RS_DIR}/target/debug/talos}"

  require_e2e_llm_key "cli_stream_real_llm_precheck"

  build_binaries
  prepare_talos_home

  cli="${TALOS_E2E_CLI_BIN:-${TALOS_RS_DIR}/target/debug/talos}"

  prepare_binary TALOS_E2E_APP_SERVER_BIN app-server app-server
  models_json="$(python3 "${TALOS_E2E_DIR}/scripts/cli_gateway.py" "${cli}" models --format json)"
  primary_model="$(select_e2e_model_from_cli_json "${models_json}")"
  primary_provider="$(select_e2e_model_provider_from_cli_json "${models_json}" "${primary_model}")"
  if [[ -z "${primary_model}" || -z "${primary_provider}" ]]; then
    echo "CASE cli_stream_select_model FAIL models=${models_json}"
    exit 1
  fi
  echo "CASE cli_stream_select_model PASS model=${primary_model}"
}

record_cli_output() {
  stdout_text="$(cat "$4")"
  stderr_text="$(cat "$5")"
  events_text="${stdout_text}"$'\n'"${stderr_text}"
  response_json="$(STDOUT_TEXT="${stdout_text}" STDERR_TEXT="${stderr_text}" python3 - <<'PY'
import json
import os
print(json.dumps({
    "stdout": os.environ.get("STDOUT_TEXT", ""),
    "stderr": os.environ.get("STDERR_TEXT", ""),
}, ensure_ascii=False))
PY
  )"
  log_case_json "$1" "{\"session_id\":\"$2\",\"model\":\"${primary_model}\",\"input\":\"$3\"}" "${response_json}"
}

assert_cli_tool_events() {
  local case_name="$1" tool="$2" events_text="$3"
  local exec_call_ids exec_started_call_id exec_remaining exec_started_block_id exec_result_call_id
  if ! echo "${events_text}" | grep -q "TOOL_CALL_STARTED name=${tool} internal=${tool}"; then
    echo "CASE ${case_name} FAIL missing_tool_started events=${events_text}"
    return 1
  fi
  if ! echo "${events_text}" | grep -q "TOOL_CALL_COMPLETED call_id="; then
    echo "CASE ${case_name} FAIL missing_tool_result events=${events_text}"
    return 1
  fi
  exec_call_ids="$(EVENTS_TEXT="${events_text}" TOOL_NAME="${tool}" python3 - <<'PY'
import os
import re

events = os.environ.get("EVENTS_TEXT", "")
tool = re.escape(os.environ["TOOL_NAME"])
started = re.search(rf"TOOL_CALL_STARTED name={tool} internal={tool} call_id=([^ ]*) block=([^\n ]+)", events)
result = re.search(rf"TOOL_CALL_COMPLETED call_id=([^\n ]+) tool={tool} internal={tool} is_error=false", events)
print(f"{started.group(1) if started else ''}\t{started.group(2) if started else ''}\t{result.group(1) if result else ''}")
PY
  )"
  exec_started_call_id="${exec_call_ids%%$'\t'*}"
  exec_remaining="${exec_call_ids#*$'\t'}"
  exec_started_block_id="${exec_remaining%%$'\t'*}"
  exec_result_call_id="${exec_remaining#*$'\t'}"
  if [[ -z "${exec_started_call_id}" || -z "${exec_started_block_id}" || -z "${exec_result_call_id}" ]]; then
    echo "CASE ${case_name} FAIL missing_tool_identity call_id=${exec_started_call_id} started_block=${exec_started_block_id} result_call_id=${exec_result_call_id}"
    return 1
  fi
  if [[ "${exec_started_call_id}" != "${exec_result_call_id}" ]]; then
    echo "CASE ${case_name} FAIL call_id_mismatch started=${exec_started_call_id} result=${exec_result_call_id}"
    return 1
  fi
}

# Preserve the canonical DreamMemory document with case-owned date, marker, and heading.
build_memory_fixture_payload() {
  MEMORY_DATE="$1" MEMORY_MARKER="$2" MEMORY_LABEL="$3" python3 - <<'PY'
import json
import os
from datetime import datetime, timezone
from zoneinfo import ZoneInfo

occurred_at = int(datetime.strptime(os.environ["MEMORY_DATE"] + " 09:30", "%Y-%m-%d %H:%M").replace(tzinfo=ZoneInfo("Asia/Shanghai")).timestamp())
generated_at = datetime.fromtimestamp(occurred_at, timezone.utc).isoformat().replace("+00:00", "Z")
content = f"""---
type: DreamMemory
title: Dream Memory {os.environ["MEMORY_DATE"]}
description: Durable memories formed for {os.environ["MEMORY_DATE"]}.
tags: [talos, dream-memory]
status: stable
generated:
  by: user:anonymous
  at: "{generated_at}"
---

# Dream Memory {os.environ["MEMORY_DATE"]}

<!-- talos:dream-memory:start -->

## Memories

<!-- talos:dream-memory:entry key="mem_0123456789abcdef0123456789abcdef" -->
### {os.environ["MEMORY_LABEL"]}

- **Occurred At:** {occurred_at}
- **Kind:** fact
- **Importance:** normal

{os.environ["MEMORY_MARKER"]}

<!-- talos:dream-memory:end -->
"""
print(json.dumps({
    "date": os.environ["MEMORY_DATE"],
    "content": content,
}))
PY
}

start_model_fixture() {
  local fixture="$1" case_dir="$2" fixture_log="$3" failure_message="$4" attempt
  prepare_binary TALOS_E2E_MOCKLLM_BIN mockllm talos-llm-mock
  python3 "${fixture}" serve "${case_dir}" >"${fixture_log}" 2>&1 &
  fixture_pid=$!
  for ((attempt=0; attempt<100; attempt++)); do
    [[ -f "${case_dir}/port" ]] && break
    kill -0 "${fixture_pid}" 2>/dev/null || { cat "${fixture_log}" >&2; return 1; }
    sleep 0.1
  done
  [[ -f "${case_dir}/port" ]] || { echo "${failure_message}" >&2; return 1; }
}
