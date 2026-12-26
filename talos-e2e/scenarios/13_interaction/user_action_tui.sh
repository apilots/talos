#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/common.sh"
# shellcheck disable=SC1091
source "${SCRIPT_DIR}/../../scripts/tui.sh"

require_command tmux
require_command python3
build_binaries

TEST_TALOS_HOME="$(make_e2e_temp_dir "talos-tui-user-action-home")"
export TALOS_HOME="${TEST_TALOS_HOME}"
prepare_talos_home

TUI_SESSION_NAME="talos-tui-user-action-$$"
PANE_SNAPSHOT="$(scenario_report_path "tui_user_action_pane.txt")"
DATABASE_PATH="${TALOS_HOME}/data/talos.db"

cleanup() {
  tui_stop "${TUI_SESSION_NAME:-}"
  cleanup_e2e_temp_dir "${TEST_TALOS_HOME}"
}
trap cleanup EXIT

dump_failure_context() {
  tui_capture "${TUI_SESSION_NAME}" >"${PANE_SNAPSHOT}" || true
  echo "CASE tui_user_action DEBUG pane_snapshot=${PANE_SNAPSHOT}"
  if [[ -f "${TALOS_HOME}/logs/talos.log" ]]; then
    tail -n 120 "${TALOS_HOME}/logs/talos.log" || true
  fi
}

latest_action_json() {
  PYTHONPATH="${TALOS_E2E_DIR}/scripts" python3 - "${TALOS_HOME}" "${session_id:-}" <<'PY'
import json
import sys
from automation_observation import events, node_database

database = node_database(sys.argv[1])
session_id = sys.argv[2]
if not database.exists():
    print("{}")
    raise SystemExit(0)

actions = {}
latest_action_id = None
for event in events(database, session_id):
    payload = event["payload"]
    payload_type = payload.get("type")
    data = payload.get("data") or {}
    if payload_type == "waitingForInput" and data.get("type") == "userAction":
        action = data.get("action") or {}
        action_id = action.get("actionId")
        if action_id:
            actions[action_id] = {
                "action_id": action_id,
                "state": "pending",
                "params": action.get("params"),
                "response": None,
            }
            latest_action_id = action_id
    elif payload_type == "messageCompleted":
        for block in data.get("blocks") or []:
            content = block.get("content") or {}
            if content.get("type") != "userContent":
                continue
            user_content = content.get("data") or {}
            if user_content.get("type") != "userActionResponse":
                continue
            action_id = user_content.get("actionId")
            if action_id in actions:
                actions[action_id]["state"] = "resolved"
                actions[action_id]["response"] = user_content.get("response")
                latest_action_id = action_id
print(json.dumps(actions.get(latest_action_id, {})))
PY
}

wait_for_session_completed() {
  local session_id="$1"
  local anchor_text="${2:-}"
  for _ in $(seq 1 160); do
    local state
    state="$(PYTHONPATH="${TALOS_E2E_DIR}/scripts" python3 - "${TALOS_HOME}" "${session_id}" <<'PY'
import sqlite3
import sys
from automation_observation import events, node_database

database = node_database(sys.argv[1])
with sqlite3.connect(f"file:{database}?mode=ro", uri=True) as db:
    active = db.execute("SELECT active_turn_id FROM sessions WHERE session_key=?", (sys.argv[2],)).fetchone()
if active and active[0]:
    print("active")
else:
    history = events(database, sys.argv[2])
    print(history[-1]["payload"]["type"] if history else "")
PY
)"
    if [[ "${state}" == "turnCompleted" ]]; then
      tui_wait_for_turn_idle "${TUI_SESSION_NAME}" "${anchor_text}" 80 0.25 "${PANE_SNAPSHOT}"
      return $?
    fi
    if [[ "${state}" == "turnFailed" ]]; then
      echo "Agent Turn failed while waiting for completion." >&2
      return 1
    fi
    sleep 0.25
  done
  return 1
}

wait_for_overlay_closed() {
  for _ in $(seq 1 120); do
    local snapshot
    snapshot="$(tui_capture "${TUI_SESSION_NAME}" || true)"
    if ! grep -Fq "Talos needs your input" <<<"${snapshot}" && ! grep -Fq "Choose what Talos is allowed to do" <<<"${snapshot}"; then
      return 0
    fi
    sleep 0.25
  done
  return 1
}

wait_for_action_state() {
  local expected_state="$1"
  local previous_action_id="${2:-}"
  for _ in $(seq 1 160); do
    local action_json action_id state
    action_json="$(latest_action_json)"
    action_id="$(json_get "${action_json}" "action_id")"
    state="$(json_get "${action_json}" "state")"
    if [[ -n "${action_id}" && "${action_id}" != "${previous_action_id}" && "${state}" == "${expected_state}" ]]; then
      printf '%s\n' "${action_json}"
      return 0
    fi
    sleep 0.25
  done
  return 1
}

tmux new-session -d -x 200 -y 40 -s "${TUI_SESSION_NAME}" \
  "cd '${TALOS_RS_DIR}' && TALOS_HOME='${TALOS_HOME}' TALOS_RESOURCE_DIR='${TALOS_RESOURCE_DIR}' '${TALOS_E2E_CLI_BIN}'"
if ! tui_wait_for_text "${TUI_SESSION_NAME}" "Type a message, Ctrl+V an image, or use /help" 120 0.25 "${PANE_SNAPSHOT}"; then
  dump_failure_context
  echo "CASE tui_user_action_bootstrap FAIL"
  exit 1
fi

tui_send_input "${TUI_SESSION_NAME}" "Reply with exactly TUI_USER_ACTION_READY"
for _ in $(seq 1 160); do
  session_id="$(tui_latest_session_id "${DATABASE_PATH}")"
  if [[ -n "${session_id}" ]]; then
    break
  fi
  sleep 0.25
done
if [[ -z "${session_id:-}" ]]; then
  dump_failure_context
  echo "CASE tui_user_action_session FAIL"
  exit 1
fi
if ! wait_for_session_completed "${session_id}" "TUI_USER_ACTION_READY"; then
  dump_failure_context
  echo "CASE tui_user_action_session_idle FAIL"
  exit 1
fi
echo "CASE tui_user_action_session PASS session_id=${session_id}"

tui_send_command "${TUI_SESSION_NAME}" "/permissions"
if ! tui_wait_for_text "${TUI_SESSION_NAME}" "Choose what Talos is allowed to do" 80 0.25 "${PANE_SNAPSHOT}"; then
  dump_failure_context
  echo "CASE tui_permissions_picker FAIL"
  exit 1
fi
# A fresh session starts on the runtime default, one row above Ask for approval.
tmux send-keys -t "${TUI_SESSION_NAME}" Down Enter >/dev/null
for _ in $(seq 1 80); do
  display="$(python3 "${TALOS_E2E_DIR}/scripts/automation_observation.py" "${TALOS_HOME}" "${session_id}")"
  effective_mode="$(json_get "${display}" "permission_mode")"
  if [[ "${effective_mode}" == "askForApproval" ]]; then
    break
  fi
  sleep 0.25
done
if [[ "${effective_mode:-}" != "askForApproval" ]]; then
  dump_failure_context
  echo "CASE tui_permissions_mode FAIL mode=${effective_mode:-}"
  exit 1
fi
if ! wait_for_overlay_closed; then
  dump_failure_context
  echo "CASE tui_permissions_close FAIL"
  exit 1
fi
echo "CASE tui_permissions_mode PASS mode=${effective_mode}"

question_prompt="You must call AskUserQuestion exactly once. Use header TUI Choice, question Choose delivery, and exactly these options: id now, label Now, description Deliver now; id later, label Later, description Deliver later. After receiving the answer, respond with exactly TUI_QUESTION_OPTION_OK"
tui_send_input "${TUI_SESSION_NAME}" "${question_prompt}"
if ! first_pending="$(wait_for_action_state "pending")"; then
  dump_failure_context
  echo "CASE tui_question_option_waiting FAIL"
  exit 1
fi
first_action_id="$(json_get "${first_pending}" "action_id")"
if ! tui_wait_for_text "${TUI_SESSION_NAME}" "Talos needs your input" 80 0.25 "${PANE_SNAPSHOT}"; then
  dump_failure_context
  echo "CASE tui_question_option_overlay FAIL"
  exit 1
fi
tui_stop "${TUI_SESSION_NAME}"
tmux new-session -d -x 200 -y 40 -s "${TUI_SESSION_NAME}" \
  "cd '${TALOS_RS_DIR}' && TALOS_HOME='${TALOS_HOME}' TALOS_RESOURCE_DIR='${TALOS_RESOURCE_DIR}' '${TALOS_E2E_CLI_BIN}'"
if ! tui_wait_for_text "${TUI_SESSION_NAME}" "Type a message, Ctrl+V an image, or use /help" 120 0.25 "${PANE_SNAPSHOT}"; then
  dump_failure_context
  echo "CASE tui_question_reconnect_bootstrap FAIL"
  exit 1
fi
tui_send_command "${TUI_SESSION_NAME}" "/sessions"
if ! tui_wait_for_text "${TUI_SESSION_NAME}" "Resume a previous session" 80 0.25 "${PANE_SNAPSHOT}"; then
  dump_failure_context
  echo "CASE tui_question_reconnect_picker FAIL"
  exit 1
fi
if ! tui_wait_for_text "${TUI_SESSION_NAME}" "1 / 1" 80 0.25 "${PANE_SNAPSHOT}"; then
  dump_failure_context
  echo "CASE tui_question_reconnect_session_list FAIL"
  exit 1
fi
tmux send-keys -t "${TUI_SESSION_NAME}" Enter >/dev/null
if ! tui_wait_for_text "${TUI_SESSION_NAME}" "Talos needs your input" 120 0.25 "${PANE_SNAPSHOT}"; then
  dump_failure_context
  echo "CASE tui_question_reconnect_overlay FAIL"
  exit 1
fi
recovered_pending="$(latest_action_json)"
if [[ "$(json_get "${recovered_pending}" "action_id")" != "${first_action_id}" || "$(json_get "${recovered_pending}" "state")" != "pending" ]]; then
  dump_failure_context
  echo "CASE tui_question_reconnect_identity FAIL action=${recovered_pending}"
  exit 1
fi
echo "CASE tui_question_reconnect PASS action_id=${first_action_id}"
tmux send-keys -t "${TUI_SESSION_NAME}" Enter >/dev/null
if ! first_resolved="$(wait_for_action_state "resolved" "")"; then
  dump_failure_context
  echo "CASE tui_question_option_submit FAIL"
  exit 1
fi
FIRST_RESOLVED="${first_resolved}" FIRST_ACTION_ID="${first_action_id}" python3 - <<'PY'
import json
import os

action = json.loads(os.environ["FIRST_RESOLVED"])
assert action["action_id"] == os.environ["FIRST_ACTION_ID"], action
assert action["response"] == {
    "type": "question",
    "response": {"type": "selectedOption", "optionId": "now"},
}, action
PY
echo "CASE tui_question_option PASS action_id=${first_action_id}"
if ! wait_for_session_completed "${session_id}" "TUI_QUESTION_OPTION_OK"; then
  dump_failure_context
  echo "CASE tui_question_option_resume FAIL"
  exit 1
fi
if ! wait_for_overlay_closed; then
  dump_failure_context
  echo "CASE tui_question_option_close FAIL"
  exit 1
fi

other_prompt="You must call AskUserQuestion exactly once. Use header TUI Choice, question Choose delivery, and exactly these options: id now, label Now, description Deliver now; id later, label Later, description Deliver later. After receiving the answer, respond with exactly TUI_QUESTION_OTHER_OK"
tui_send_input "${TUI_SESSION_NAME}" "${other_prompt}"
if ! second_pending="$(wait_for_action_state "pending" "${first_action_id}")"; then
  dump_failure_context
  echo "CASE tui_question_other_waiting FAIL"
  exit 1
fi
second_action_id="$(json_get "${second_pending}" "action_id")"
tmux send-keys -t "${TUI_SESSION_NAME}" Down Down Enter >/dev/null
sleep 0.25
tmux send-keys -t "${TUI_SESSION_NAME}" -l "Use a staged rollout" >/dev/null
tmux send-keys -t "${TUI_SESSION_NAME}" Enter >/dev/null
if ! second_resolved="$(wait_for_action_state "resolved" "${first_action_id}")"; then
  dump_failure_context
  echo "CASE tui_question_other_submit FAIL"
  exit 1
fi
SECOND_RESOLVED="${second_resolved}" SECOND_ACTION_ID="${second_action_id}" python3 - <<'PY'
import json
import os

action = json.loads(os.environ["SECOND_RESOLVED"])
assert action["action_id"] == os.environ["SECOND_ACTION_ID"], action
assert action["response"] == {
    "type": "question",
    "response": {"type": "freeForm", "text": "Use a staged rollout"},
}, action
PY
if ! wait_for_session_completed "${session_id}" "TUI_QUESTION_OTHER_OK"; then
  dump_failure_context
  echo "CASE tui_question_other_resume FAIL"
  exit 1
fi
echo "CASE tui_question_other PASS action_id=${second_action_id}"

approval_marker="${TEST_TALOS_HOME}/tui-denied-marker"
approval_prompt="You must call Bash exactly once with this exact command: printf tui-denied > '${approval_marker}'. Do not call any other tool. After the tool result, respond with exactly TUI_APPROVAL_DENY_OK"
tui_send_input "${TUI_SESSION_NAME}" "${approval_prompt}"
if ! approval_pending="$(wait_for_action_state "pending" "${second_action_id}")"; then
  dump_failure_context
  echo "CASE tui_approval_deny_waiting FAIL"
  exit 1
fi
approval_action_id="$(json_get "${approval_pending}" "action_id")"
APPROVAL_PENDING="${approval_pending}" python3 - <<'PY'
import json
import os

action = json.loads(os.environ["APPROVAL_PENDING"])
assert action["params"]["type"] == "sandboxApproval", action
assert action["params"]["params"]["availableDecisions"] == ["allowOnce", "deny", "cancel"], action
PY
if ! tui_wait_for_text "${TUI_SESSION_NAME}" "Permission required for Bash" 80 0.25 "${PANE_SNAPSHOT}"; then
  dump_failure_context
  echo "CASE tui_approval_deny_overlay FAIL"
  exit 1
fi
tmux send-keys -t "${TUI_SESSION_NAME}" Down Enter >/dev/null
if ! approval_resolved="$(wait_for_action_state "resolved" "${second_action_id}")"; then
  dump_failure_context
  echo "CASE tui_approval_deny_submit FAIL"
  exit 1
fi
APPROVAL_RESOLVED="${approval_resolved}" APPROVAL_ACTION_ID="${approval_action_id}" python3 - <<'PY'
import json
import os

action = json.loads(os.environ["APPROVAL_RESOLVED"])
assert action["action_id"] == os.environ["APPROVAL_ACTION_ID"], action
assert action["response"] == {
    "type": "sandboxApproval",
    "response": "deny",
}, action
PY
if ! wait_for_session_completed "${session_id}" "TUI_APPROVAL_DENY_OK"; then
  dump_failure_context
  echo "CASE tui_approval_deny_resume FAIL"
  exit 1
fi
if [[ -e "${approval_marker}" ]]; then
  dump_failure_context
  echo "CASE tui_approval_deny_side_effect FAIL"
  exit 1
fi
echo "CASE tui_approval_deny PASS action_id=${approval_action_id}"
