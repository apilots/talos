#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl

require_e2e_llm_key "real_llm_precheck"

build_binaries
start_server
trap stop_server EXIT

select_e2e_primary_model

run_language_case() {
  local language="$1" input="$2" marker="$3" grep_flags="$4"
  local case_name="messages_${language}" session_id payload response output stop
  prepare_scenario_session session_id "${case_name}_session_id"

  payload="$(build_payload "${input}")"
  response="$(send_message_response "${session_id}" "${payload}" "${language}")"
  log_case_json "${case_name}" "${payload}" "${response}"
  output="$(extract_output_text "${response}")"
  stop="$(json_get "${response}" "stop_reason")"
  if [[ -z "${output}" || "${stop}" == "error" || "${output}" == Error:* ]]; then
    echo "CASE ${case_name} FAIL response=${response}"
    exit 1
  fi
  if ! echo "${output}" | grep "${grep_flags}" "${marker}"; then
    echo "CASE ${case_name} FAIL missing=${marker} output=${output}"
    exit 1
  fi
  echo "CASE ${case_name} PASS"
  echo "DETAIL ${case_name}_output=${output}"
}

run_language_case english "Please respond in English with one short sentence containing 'english-ok'." english-ok -qi
run_language_case chinese "请用中文回复一句话，并包含“中文通过”四个字。" 中文通过 -q
