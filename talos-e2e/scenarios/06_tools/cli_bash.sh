#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"

prepare_e2e_cli_model

session_id="$(new_session_id)"
echo "CASE cli_stream_session_id PASS session_id=${session_id}"

stream_stdout="$(scenario_report_path cli_stream_stdout.log)"
stream_stderr="$(scenario_report_path cli_stream_stderr.log)"
stream_input="You must call tool 'Bash' exactly once before any final answer. Use command ls. Do not call any other tool in this turn. Do not answer from prior knowledge, prior messages, or workspace context. After the Bash tool result is returned, return the raw stdout inside <tool_output></tool_output>."

run_e2e_cli exec --session "${session_id}" --model "${primary_provider}:${primary_model}" "${stream_input}" \
  >"${stream_stdout}" 2>"${stream_stderr}"

record_cli_output "cli_chat_stream_tool_exec" "${session_id}" "${stream_input}" "${stream_stdout}" "${stream_stderr}"

if [[ -z "${stdout_text}" ]]; then
  echo "CASE cli_chat_stream_tool_exec FAIL empty_stdout"
  exit 1
fi
# Providers may return empty reasoning even with thinking enabled. Nonempty
# reasoning fidelity belongs to deterministic Provider regressions; this real-model
# scenario verifies successful tool execution and output without requiring it.
if echo "${events_text}" | grep -Eq "THINKING block=|SUMMARY "; then
  echo "DETAIL cli_chat_stream_reasoning=present"
else
  echo "DETAIL cli_chat_stream_reasoning=empty"
fi
assert_cli_tool_events "cli_chat_stream_tool_exec" "Bash" "${events_text}"

echo "CASE cli_chat_stream_tool_exec PASS"
echo "DETAIL cli_chat_stream_tool_exec_stdout=${stdout_text}"
echo "DETAIL cli_chat_stream_tool_exec_stderr=${stderr_text}"
