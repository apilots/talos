#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

prepare_e2e_cli_model

memory_stream_stdout="$(scenario_report_path cli_memory_stream_stdout.log)"
memory_stream_stderr="$(scenario_report_path cli_memory_stream_stderr.log)"
memory_session_id="$(new_session_id)"
echo "CASE cli_stream_memory_session_id PASS session_id=${memory_session_id}"

memory_stream_input="You must call MemorySearch exactly once with query talos项目 before any final answer. Do not answer from prior knowledge, prior messages, or workspace context. If no result is found, say so in one short sentence after the tool call."

run_e2e_cli exec --session "${memory_session_id}" --model "${primary_provider}:${primary_model}" "${memory_stream_input}" \
  >"${memory_stream_stdout}" 2>"${memory_stream_stderr}"

record_cli_output "cli_chat_stream_memory_search" "${memory_session_id}" "${memory_stream_input}" "${memory_stream_stdout}" "${memory_stream_stderr}"

if [[ -z "${stdout_text}" ]]; then
  echo "CASE cli_chat_stream_memory_search FAIL empty_stdout"
  exit 1
fi
assert_cli_tool_events "cli_chat_stream_memory_search" "MemorySearch" "${events_text}"

if ! echo "${events_text}" | grep -q "TOOL_CALL_STARTED name=MemorySearch internal=MemorySearch"; then
  echo "CASE cli_chat_stream_memory_search FAIL missing_memory_tool_name events=${events_text}"
  exit 1
fi

echo "CASE cli_chat_stream_memory_search PASS"
echo "DETAIL cli_chat_stream_memory_search_stdout=${stdout_text}"
echo "DETAIL cli_chat_stream_memory_search_stderr=${stderr_text}"
