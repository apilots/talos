#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

require_command curl
require_command python3
require_command mktemp

require_e2e_llm_key "grep_glob_real_llm_precheck"

TEST_TALOS_HOME="$(make_e2e_temp_dir "talos-tool-grep-glob-home")"
export TALOS_HOME="${TEST_TALOS_HOME}"

GLOB_WORKSPACE_DIR="${TALOS_HOME}/workspace-talos/anonymous"
GREP_WORKSPACE_DIR="${TALOS_HOME}/workspace-talos/anonymous"
DOC_DIR="${GLOB_WORKSPACE_DIR}/docs"
SRC_DIR="${GREP_WORKSPACE_DIR}/src"
mkdir -p "${DOC_DIR}" "${SRC_DIR}"
GLOB_FILE="docs/alpha.md"
GREP_FILE="src/search_target.txt"
GREP_MARKER="grep-marker-$(date '+%Y%m%d%H%M%S')-$$"

cat > "${GLOB_WORKSPACE_DIR}/${GLOB_FILE}" <<'EOF'
# Alpha
glob fixture
EOF
cat > "${GREP_WORKSPACE_DIR}/${GREP_FILE}" <<EOF
search fixture
${GREP_MARKER}
EOF

build_binaries
start_server
trap 'cleanup_server_home "${TEST_TALOS_HOME}"' EXIT

select_e2e_primary_model "grep_glob"

run_search_case() {
  local tool="$1" log_name="$2" arguments="$3" marker="$4"
  local case_name="tool_${log_name}" session_id payload response output result
  prepare_scenario_session session_id "${case_name}_session_id"

  payload="$(build_payload "You must call tool '${tool}' exactly once with ${arguments}. Do not write any visible text before calling the tool. After the tool result, the final visible answer must be exactly ${marker}")"
  response="$(send_message_response "${session_id}" "${payload}" "${log_name}")"
  log_case_json "${case_name}" "${payload}" "${response}"
  check_tool_output output "${case_name}" "${response}" "${marker}" missing_path
  result="$(python3 -c 'import json,sys; d=json.load(sys.stdin); results=[i for i in d.get("output", []) if i.get("type")=="tool_result"]; print(results[0].get("tool_name","") if results else "")' <<< "${response}")"
  if [[ "${result}" != "${tool}" ]]; then
    echo "CASE ${case_name} FAIL unexpected_tool result=${result}"
    exit 1
  fi
  echo "CASE ${case_name} PASS"
  echo "DETAIL ${case_name}_output=${output}"
}

run_search_case Glob glob "pattern docs/*.md" "GLOB_OK:${GLOB_FILE}"
run_search_case Grep grep "pattern ${GREP_MARKER} and path src" "GREP_OK:${GREP_FILE}"
