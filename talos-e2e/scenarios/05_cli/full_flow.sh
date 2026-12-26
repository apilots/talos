#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command "${TALOS_E2E_CLI_BIN:-${TALOS_RS_DIR}/target/debug/talos}"

if [[ "${1:-}" != "--with-host" ]]; then
  build_binaries
  prepare_binary TALOS_E2E_APP_SERVER_BIN app-server app-server
  prepare_talos_home
  exec python3 "${TALOS_E2E_DIR}/scripts/cli_gateway.py" bash "$0" --with-host
fi

cli="${TALOS_E2E_CLI_BIN:-${TALOS_RS_DIR}/target/debug/talos}"

run_cli() {
  "${cli}" "$@" 2>&1
}

models_json="$(run_cli models --format json)"
log_case_json "cli_select_models" "{}" "${models_json}"
primary_model="$(select_e2e_model_from_cli_json "${models_json}")"
primary_provider="$(select_e2e_model_provider_from_cli_json "${models_json}" "${primary_model}")"
secondary_pair="$(MODELS_JSON="${models_json}" PRIMARY_PROVIDER="${primary_provider}" PRIMARY_MODEL="${primary_model}" python3 - <<'PY'
import json
import os

payload = json.loads(os.environ["MODELS_JSON"])
arr = payload.get("models", []) if isinstance(payload, dict) else payload
primary = (os.environ["PRIMARY_PROVIDER"], os.environ["PRIMARY_MODEL"])
for item in arr:
    if isinstance(item, dict):
        pair = (item.get("provider", ""), item.get("id", ""))
        if pair[0] and pair[1] and pair != primary:
            print(f"{pair[0]}\t{pair[1]}")
            raise SystemExit(0)
print("\t")
PY
)"
secondary_provider="${secondary_pair%%$'\t'*}"
secondary_model="${secondary_pair#*$'\t'}"
if [[ -z "${primary_model}" || -z "${primary_provider}" || -z "${secondary_model}" || -z "${secondary_provider}" ]]; then
  echo "CASE cli_select_models FAIL models=${models_json}"
  exit 1
fi
echo "CASE cli_select_models PASS primary=${primary_model} secondary=${secondary_model}"

models_output="$(run_cli models)"
log_case_json "cli_models" "{\"command\":\"models\"}" "${models_output}"
if ! echo "${models_output}" | grep -q "Available models"; then
  echo "CASE cli_models FAIL output=${models_output}"
  exit 1
fi
echo "CASE cli_models PASS"

session_id="$(new_session_id)"
echo "CASE cli_session_id PASS session_id=${session_id}"

in_output="$(run_cli exec --session "${session_id}" --model "${primary_provider}:${primary_model}" "hello from cli scenario")"
log_case_json "cli_exec_in_session" "{\"command\":\"exec\",\"session_id\":\"${session_id}\",\"input\":\"hello from cli scenario\"}" "${in_output}"
if [[ -z "${in_output}" || "${in_output}" == Error:* ]]; then
  echo "CASE cli_exec_in_session FAIL output=${in_output}"
  exit 1
fi
if is_e2e_mock_case && ! echo "${in_output}" | grep -Fq "MOCK_CLI_FULL_FLOW_PRIMARY_REPLY_OK"; then
  echo "CASE cli_exec_in_session FAIL missing_scripted_reply output=${in_output}"
  exit 1
fi
echo "CASE cli_exec_in_session PASS"
echo "DETAIL cli_exec_in_session_output=${in_output}"

set_model_output="$(run_cli session set-model "${session_id}" "${secondary_provider}:${secondary_model}")"
log_case_json "cli_set_model" "{\"command\":\"session set-model\",\"session_id\":\"${session_id}\",\"model\":\"${secondary_model}\"}" "${set_model_output}"
if ! echo "${set_model_output}" | grep -q "Session model updated"; then
  echo "CASE cli_set_model FAIL output=${set_model_output}"
  exit 1
fi
info_output="$(run_cli session info "${session_id}")"
log_case_json "cli_session_info" "{\"command\":\"session info\",\"session_id\":\"${session_id}\"}" "${info_output}"
if ! echo "${info_output}" | grep -Fq "${secondary_provider}:${secondary_model}"; then
  echo "CASE cli_set_model FAIL model_not_persisted expected=${secondary_provider}:${secondary_model} info=${info_output}"
  exit 1
fi
echo "CASE cli_set_model PASS"

list_output="$(run_cli session list --limit 5)"
log_case_json "cli_session_list" "{\"command\":\"session list\",\"limit\":5}" "${list_output}"
if ! echo "${list_output}" | grep -q "${session_id}"; then
  echo "CASE cli_session_list FAIL output=${list_output}"
  exit 1
fi
echo "CASE cli_session_list PASS"

status_output="$(run_cli status)"
log_case_json "cli_status" '{"command":"status"}' "${status_output}"
grep -Fxq "Status: Talos runtime accessible" <<<"${status_output}"
grep -Fxq "Active sessions: 1" <<<"${status_output}"
grep -Eq '^Available models: [1-9][0-9]*$' <<<"${status_output}"
echo "CASE cli_status PASS"
