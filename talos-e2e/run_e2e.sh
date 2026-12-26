#!/usr/bin/env bash
set -euo pipefail

TALOS_E2E_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${TALOS_E2E_DIR}/scripts/common.sh"

SCENARIO_ROOT="${TALOS_E2E_DIR}/scenarios"
RUNNER="${TALOS_E2E_DIR}/scripts/runner.py"
RESULT_REPORT="${TALOS_E2E_DIR}/scripts/result_report.py"

usage() {
  cat <<'EOF'
Usage:
  talos-e2e/run_e2e.sh [--model-mode mock|live] [--list | --check]
  talos-e2e/run_e2e.sh [--model-mode mock|live] --group 06_tools [--list | --check]
  talos-e2e/run_e2e.sh [--model-mode mock|live] --case 05_cli/full_flow [--list | --check]
  talos-e2e/run_e2e.sh [--model-mode mock|live] --case 05_cli/full_flow --rerun-of <initial-run-id> [--note <text>]

Options:
  --model-mode <m> Model execution policy: mock (default) or live (explicit real credentials)
  --group <name>   Select one discovered numbered group
  --case <name>    Select one discovered case by relative path or unique basename
  --list          List selected paths only; no .env, preflight, builds or reports
  --check         Check selected environment prerequisites without running cases
  --rerun-of <id> Add a targeted case execution to a finished initial run
  --note <text>   Single-line case note with failure cause and fix, if known
  --prices <file> Explicit provider/model rate snapshot for estimating observed cost

Without a selector, discover every numbered root case and group. Missing
prerequisites block execution; scenarios are never silently omitted.
Model mode defaults to mock regardless of provider keys in the environment.
EOF
}

build_required_binaries() {
  local binaries binary
  binaries="$(python3 "${RUNNER}" binaries "${SCENARIO_ROOT}" "${selected_cases[@]}")"
  if [[ "${binaries}" == "mockllm" ]]; then
    export TALOS_E2E_REQUIRED_BINARIES_READY=1
    return 0
  fi
  while IFS= read -r binary; do
    case "${binary}" in
      server) build_server_binary ;;
      cli) build_cli_binary ;;
      connections) build_connections_binary ;;
      app_server) prepare_binary TALOS_E2E_APP_SERVER_BIN app-server app-server ;;
      test_client) prepare_binary TALOS_E2E_APP_SERVER_TEST_CLIENT_BIN talos-app-server-test-client talos-app-server-test-client ;;
      mockllm) prepare_binary TALOS_E2E_MOCKLLM_BIN mockllm talos-llm-mock ;;
      sandbox) if [[ "$(uname -s)" == "Linux" ]]; then build_sandbox_binary; fi ;;
    esac
  done <<< "${binaries}"
  # Linux execution discovers the sandbox launcher beside runtime binaries.
  if [[ "$(uname -s)" == "Linux" && -n "${binaries}" ]]; then build_sandbox_binary; fi
  export TALOS_E2E_REQUIRED_BINARIES_READY=1
}

declare -a scenarios=() selected_cases=()
case_name=""
group_name=""
model_mode="${TALOS_E2E_MODEL_MODE:-mock}"
list_only=0
check_only=0
rerun_of=""
case_note=""
prices=""
while [[ $# -gt 0 ]]; do
  case "$1" in
    --model-mode)
      if [[ -z "${2:-}" || "${2}" == -* ]]; then
        echo "--model-mode requires a value (mock or live)" >&2
        exit 2
      fi
      model_mode="$2"
      shift 2
      ;;
    --case|--group)
      if [[ -z "${2:-}" || "${2}" == -* || -n "${case_name}${group_name}" ]]; then
        echo "Provide exactly one --case or --group selector with a value" >&2
        exit 2
      fi
      if [[ "$1" == --case ]]; then case_name="$2"; else group_name="$2"; fi
      shift 2
      ;;
    --list) list_only=1; shift ;;
    --check) check_only=1; shift ;;
    --rerun-of|--note|--prices)
      if [[ -z "${2:-}" || "${2}" == --* ]]; then
        echo "$1 requires a value" >&2
        exit 2
      fi
      case "$1" in
        --rerun-of) rerun_of="$2" ;;
        --note) case_note="$2" ;;
        --prices) prices="$2" ;;
      esac
      shift 2 ;;
    -h|--help) usage; exit 0 ;;
    *) echo "Unknown argument: $1" >&2; usage >&2; exit 2 ;;
  esac
done
if [[ "${model_mode}" != "mock" && "${model_mode}" != "live" ]]; then
  echo "Invalid --model-mode / TALOS_E2E_MODEL_MODE: ${model_mode} (expected mock or live)" >&2
  exit 2
fi
if [[ "${list_only}" == 1 && "${check_only}" == 1 ]]; then
  echo "--list and --check are mutually exclusive" >&2
  exit 2
fi
if [[ ( -n "${rerun_of}${case_note}" && -z "${case_name}" ) ||
      ( -n "${rerun_of}${case_note}${prices}" && ( "${list_only}" == 1 || "${check_only}" == 1 ) ) ]]; then
  echo "--rerun-of and --note require an executing --case; --prices requires execution" >&2
  exit 2
fi
command -v python3 >/dev/null || { echo "Python 3.9+ is required for scenario discovery" >&2; exit 2; }
selection="$(python3 "${RUNNER}" select "${SCENARIO_ROOT}" "${group_name}" "${case_name}")"
while IFS= read -r scenario; do
  selected_cases+=("${scenario}")
  scenarios+=("${SCENARIO_ROOT}/${scenario}")
done <<< "${selection}"
if [[ "${list_only}" == 1 ]]; then
  printf '%s\n' "${selected_cases[@]}"
  exit 0
fi

readonly _talos_e2e_selected_model_mode="${model_mode}"
load_env
# Pin resolved model mode after loading .env so provider keys or .env never implicitly enable live mode.
export TALOS_E2E_MODEL_MODE="${_talos_e2e_selected_model_mode}"
unset TALOS_E2E_MOCK_LLM_URL TALOS_E2E_CASE_MODEL_MODE TALOS_E2E_CONTRACT_AUTH TALOS_E2E_CASE_EXECUTION_TYPE
if [[ -d "${TALOS_RS_DIR}/crates/common/llm/mock/python" ]]; then
  export PYTHONPATH="${TALOS_RS_DIR}/crates/common/llm/mock/python${PYTHONPATH:+:${PYTHONPATH}}"
fi
if [[ -z "${rerun_of}${prices}" ]]; then prices="${TALOS_E2E_PRICES:-}"; fi
# Preserve the existing standalone sandbox case's extra Linux acceptance.
export TALOS_E2E_SINGLE_CASE=""
if [[ -n "${case_name}" ]]; then export TALOS_E2E_SINGLE_CASE="${selected_cases[0]}"; fi
timestamp="$(date '+%Y%m%d_%H%M%S')"
export TALOS_E2E_RUN_ID="${timestamp}-$$"
report_file="${REPORT_ROOT}/e2e_report_${TALOS_E2E_RUN_ID}.md"
latest_file="${REPORT_ROOT}/latest_report.md"
mkdir -p "${REPORT_ROOT}"
preflight_log="${REPORT_ROOT}/preflight_${TALOS_E2E_RUN_ID}.log"
if [[ "${check_only}" == 0 ]]; then
  python3 "${RESULT_REPORT}" "${REPORT_ROOT}" "${TALOS_E2E_RUN_ID}" start \
    "${rerun_of}" "${case_note}" "${prices}" "${selected_cases[@]}"
fi
preflight_rc=0
python3 "${RUNNER}" check "${SCENARIO_ROOT}" "${selected_cases[@]}" >"${preflight_log}" 2>&1 || preflight_rc=$?
if [[ "${preflight_rc}" != 0 && "${preflight_rc}" != 3 ]]; then
  cat "${preflight_log}" >&2
  echo "E2E blocked before build/execution. Prerequisites: ${preflight_log}" >&2
  if [[ "${check_only}" == 0 ]]; then
    python3 "${RESULT_REPORT}" "${REPORT_ROOT}" "${TALOS_E2E_RUN_ID}" finish 1 preflight
  fi
  exit 1
fi
cat "${preflight_log}"
if [[ "${check_only}" == 1 ]]; then
  [[ "${preflight_rc}" == 0 ]]
  exit $?
fi
mkdir -p "${TALOS_E2E_TMP_ROOT}"
export npm_config_cache="${TALOS_E2E_NPM_CACHE:-${TALOS_E2E_TMP_ROOT}/npm-cache}"
mkdir -p "${npm_config_cache}"
export TALOS_E2E_RESOURCE_ROOT="${TALOS_E2E_TMP_ROOT}/runs/${TALOS_E2E_RUN_ID}"
export PYTHONPATH="${TALOS_E2E_DIR}/scripts${PYTHONPATH:+:${PYTHONPATH}}"
mkdir -p "${TALOS_E2E_RESOURCE_ROOT}/shared"
active_case=""
stage="build"
finish_run() {
  local status=$?
  if [[ "${status}" == 0 && "${stage}" != finished ]]; then status=1; fi
  trap - EXIT
  trap '' INT TERM
  if [[ -n "${active_case}" ]]; then
    kill -TERM "${active_case}" 2>/dev/null || true
    wait "${active_case}" 2>/dev/null || true
  fi
  if python3 "${TALOS_E2E_DIR}/scripts/lifecycle.py" cleanup; then
    rm -rf "${TALOS_E2E_RESOURCE_ROOT}"
  else
    echo "Run cleanup failed; ownership records retained: ${TALOS_E2E_RESOURCE_ROOT}" >&2
    stage="cleanup"
    if [[ -f "${report_file}" ]]; then
      # shellcheck disable=SC2016
      printf '\n## Run cleanup\n\nFAIL: owned resources remain in `%s`.\n' "${TALOS_E2E_RESOURCE_ROOT}" >> "${report_file}"
    fi
    [[ "${status}" != 0 ]] || status=1
  fi
  if [[ -f "${report_file}" ]]; then
    python3 - "${report_file}" "${latest_file}" "${TALOS_E2E_RUN_ID}" <<'PY'
import os
from pathlib import Path
import shutil
import sys
source, latest, run_id = sys.argv[1:]
temporary = Path(latest + '.' + run_id + '.tmp')
try:
    shutil.copyfile(source, temporary)
    os.replace(temporary, latest)
finally:
    temporary.unlink(missing_ok=True)
PY
  fi
  if ! python3 "${RESULT_REPORT}" "${REPORT_ROOT}" "${TALOS_E2E_RUN_ID}" finish "${status}" "${stage}"; then
    [[ "${status}" != 0 ]] || status=1
  fi
  if [[ "${status}" == 0 ]]; then echo "E2E passed. Report: ${report_file}"; fi
  exit "${status}"
}
trap finish_run EXIT
trap 'exit 130' INT
trap 'exit 143' TERM
build_required_binaries
stage="execution"

pass_count=0
fail_count=0
live_only_count=0
incomplete_count=0

{
  echo "# Talos 端到端集成测试报告"
  echo
  echo "- 执行时间: $(date '+%Y-%m-%d %H:%M:%S %z')"
  echo "- 工作目录: ${REPO_ROOT}"
  echo "- E2E 目录: ${TALOS_E2E_DIR}"
  echo "- Rust 目录: ${TALOS_RS_DIR}"
  echo "- 模型模式: ${TALOS_E2E_MODEL_MODE}"
  echo "- 服务端: ${TALOS_E2E_SERVER_BIN:-not required}"
  echo "- 终端客户端: ${TALOS_E2E_CLI_BIN:-not required}"
  echo
  echo "## 场景执行结果"
  echo
} > "${report_file}"

for scenario in "${scenarios[@]}"; do
  script_path="${scenario}"
  scenario_name="${script_path#"${SCENARIO_ROOT}"/}"
  scenario_report_dir="${REPORT_ROOT}/runs/${TALOS_E2E_RUN_ID}/cases/${scenario_name%.sh}"
  log_file="${scenario_report_dir}/scenario.log"
  mkdir -p "${scenario_report_dir}"
  chmod +x "${script_path}"
  echo "Running ${scenario_name}..."
  IFS=$'\t' read -r case_classification case_execution_type case_contract_auth < <(
    python3 "${RUNNER}" case-meta "${SCENARIO_ROOT}" "${scenario_name}"
  )
  if [[ "${TALOS_E2E_MODEL_MODE}" == "mock" && ( "${case_classification}" == "live_only" || "${case_classification}" == "incomplete" ) ]]; then
    if [[ "${case_classification}" == "live_only" ]]; then
      {
        echo "LIVE_ONLY: ${scenario_name} requires live model execution and is not run in mock mode."
        echo "Rerun explicitly with: talos-e2e/run_e2e.sh --model-mode live --case ${scenario_name%.sh}"
      } > "${log_file}"
      printf '{"status":"LIVE_ONLY","exit_code":0,"seconds":0,"model_execution":"%s","usage":[],"coverage":"N/A (live_only)"}\n' "${case_execution_type}" > "${scenario_report_dir}/result.json"
      status="LIVE_ONLY"
      live_only_count=$((live_only_count + 1))
    else
      {
        echo "INCOMPLETE: ${scenario_name} is not yet migrated to local mock mode and was not executed."
        echo "Migrate the case to mock fixtures or rerun with: talos-e2e/run_e2e.sh --model-mode live --case ${scenario_name%.sh}"
      } > "${log_file}"
      printf '{"status":"INCOMPLETE","exit_code":1,"seconds":0,"model_execution":"%s","usage":[],"coverage":"N/A (incomplete)"}\n' "${case_execution_type}" > "${scenario_report_dir}/result.json"
      status="INCOMPLETE"
      incomplete_count=$((incomplete_count + 1))
    fi
  else
    # Full runs use the same group semantics as --group, without repeating
    # each native sandbox case's standalone Docker expansion before case99.
    effective_group="${group_name}"
    if [[ -z "${case_name}" && "${scenario_name}" == */* ]]; then effective_group="${scenario_name%%/*}"; fi
    case_model_mode=""
    if [[ "${case_execution_type}" == "mock" ]]; then
      case_model_mode="mock"
    fi
    TALOS_E2E_CASE_MODEL_MODE="${case_model_mode}" TALOS_E2E_CASE_EXECUTION_TYPE="${case_execution_type}" TALOS_E2E_CONTRACT_AUTH="${case_contract_auth}" TALOS_E2E_CASE_ID="${scenario_name%.sh}" TALOS_E2E_GROUP_NAME="${effective_group}" TALOS_SCENARIO_NAME="${scenario_name%.sh}" TALOS_SCENARIO_REPORT_DIR="${scenario_report_dir}" python3 "${TALOS_E2E_DIR}/scripts/case_run.py" "${script_path}" "${scenario_report_dir}/result.json" >"${log_file}" 2>&1 &
    active_case=$!
    if wait "${active_case}"; then
      status="PASS"
      pass_count=$((pass_count + 1))
    else
      status="FAIL"
      fail_count=$((fail_count + 1))
    fi
    active_case=""
  fi
  scenario_elapsed_secs="$(python3 "${RESULT_REPORT}" "${REPORT_ROOT}" "${TALOS_E2E_RUN_ID}" publish "${scenario_name%.sh}")"
  echo "Finished ${scenario_name} (${status}), elapsed seconds: ${scenario_elapsed_secs}"

  {
    echo "### 场景 ${scenario_name}"
    echo
    echo "- 状态: ${status}"
    echo "- 模型执行: ${case_execution_type}"
    echo "- 耗时(秒): ${scenario_elapsed_secs}"
    echo "- 日志: \`${log_file}\`"
    echo
    echo '```text'
    cat "${log_file}"
    echo '```'
    echo
  } >> "${report_file}"
done

{
  echo "## 汇总"
  echo
  echo "- 场景总数: ${#scenarios[@]}"
  echo "- 通过: ${pass_count}"
  echo "- 失败: ${fail_count}"
  if [[ "${live_only_count}" -gt 0 ]]; then
    echo "- 仅 Live (Mock 模式未执行): ${live_only_count}"
  fi
  if [[ "${incomplete_count}" -gt 0 ]]; then
    echo "- 未迁移 (Mock 模式未执行): ${incomplete_count}"
  fi
} >> "${report_file}"
stage="finished"

if [[ "${fail_count}" -gt 0 || "${incomplete_count}" -gt 0 ]]; then
  echo "E2E failed (fail=${fail_count}, incomplete=${incomplete_count}). Report: ${report_file}" >&2
  exit 1
fi
