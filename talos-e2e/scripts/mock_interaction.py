"""Scenario-specific MockLlmServer handlers for 13_interaction."""

from __future__ import annotations

import os
from pathlib import Path
import re
import time
from typing import Any

from mock_common import (
    HandlerFactory,
    _match_tool_result,
    _message_text,
    _offered_tool_names,
    _role_texts,
    _tail_tool_results,
)
from mock_tool_helpers import (
    HandlerResult,
    assert_bash_ok,
    assert_file_read_ok,
    assert_question_answer,
    assert_tool_error,
    require_match,
    require_tool,
    start_stream_request,
)


def _parse_question_options(case_id: str, prompt: str) -> tuple[str, str, list[dict[str, str]]]:
    header = require_match(case_id, r"header\s+([^,]+),", prompt, "AskUserQuestion header").strip()
    question = require_match(case_id, r"question\s+([^,]+),", prompt, "AskUserQuestion question").strip()
    options = [
        {"id": m.group(1).strip(), "label": m.group(2).strip(), "description": m.group(3).strip()}
        for m in re.finditer(r"id\s+([^,\s]+),\s*label\s+([^,]+),\s*description\s+([^;.]+)", prompt)
    ]
    if len(options) < 2:
        raise AssertionError(f"{case_id}: AskUserQuestion prompt missing options")
    return header, question, options


def _interaction_handler(
    case_id: str,
    ready_marker: str,
    question_turns: list[tuple[str, str, str]],
    approval_turns: list[tuple[str, str]],
    *,
    mode_read_turns: int = 0,
) -> HandlerResult:
    """Shared deterministic handler for HTTP, TUI, and Desktop interaction scenarios.

    question_turns: list of (answer_type, expected_value, reply_marker)
    approval_turns: list of (expected_outcome: "allowOnce"|"deny"|"cancel", reply_marker)
    """
    total_turns = 1 + mode_read_turns + len(question_turns) + len(approval_turns)
    state: dict[str, Any] = {
        "turn": 0,
        "pending_call_id": None,
        "read_paths": [],
        "proven_read_paths": {},
        "read_index": 0,
        "mode_marker": None,
    }

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        last_user, tool_results = _tail_tool_results(body)
        turn = state["turn"]

        if turn == 0:
            if ready_marker not in last_user:
                raise AssertionError(f"{case_id}: missing readiness marker {ready_marker!r}")
            state["turn"] = 1
            return {"text": ready_marker}

        if 1 <= turn <= mode_read_turns:
            if not tool_results:
                require_tool(case_id, body, "Read")
                raw_paths = require_match(case_id, r"in this order:\s+(.+?)\.\s+Do not call", last_user, "Read paths")
                paths = [item.strip() for item in raw_paths.split(",") if item.strip()]
                if len(paths) != 3:
                    raise AssertionError(f"{case_id}: expected 3 Read paths, got {len(paths)}")
                marker = require_match(case_id, r"respond with exactly\s+(\S+)", last_user, "mode marker")
                state.update(
                    read_paths=paths,
                    read_index=0,
                    mode_marker=marker,
                    pending_call_id=f"call_mode_{turn}_read_1",
                )
                return {"tool": {"id": state["pending_call_id"], "name": "Read", "arguments": {"path": paths[0]}}}

            expected_id = state["pending_call_id"]
            if expected_id is None:
                raise AssertionError(f"{case_id}: unexpected Read result without pending call")
            idx = state["read_index"]
            expected_path = state["read_paths"][idx]
            actual_path, content = assert_file_read_ok(case_id, _match_tool_result(case_id, tool_results, expected_id))
            resolved_actual = Path(actual_path).resolve()
            resolved_expected = Path(expected_path).resolve()
            if resolved_actual != resolved_expected:
                raise AssertionError(f"{case_id}: file_read path mismatch for Read #{idx + 1}")
            expected_content = f"DESKTOP_MODE_CONTENT_{idx + 1}"
            if turn == 1:
                if expected_content not in content:
                    raise AssertionError(f"{case_id}: initial mode Read missing {expected_content}")
                state["proven_read_paths"][idx] = resolved_actual
            else:
                proven = state["proven_read_paths"].get(idx)
                cached_markers = {
                    f"File unchanged since last read: {actual_path}",
                    f"File unchanged since last read: {expected_path}",
                }
                if proven != resolved_actual or (
                    expected_content not in content and content.strip() not in cached_markers
                ):
                    raise AssertionError(f"{case_id}: subsequent mode Read did not match content or exact cached marker")
            idx += 1
            if idx < len(state["read_paths"]):
                state["read_index"] = idx
                state["pending_call_id"] = f"call_mode_{turn}_read_{idx + 1}"
                return {
                    "tool": {
                        "id": state["pending_call_id"],
                        "name": "Read",
                        "arguments": {"path": state["read_paths"][idx]},
                    }
                }
            state["pending_call_id"] = None
            state["turn"] += 1
            return {"text": state["mode_marker"]}

        q_offset = turn - (1 + mode_read_turns)
        if 0 <= q_offset < len(question_turns):
            answer_type, expected_value, marker = question_turns[q_offset]
            if not tool_results:
                require_tool(case_id, body, "AskUserQuestion")
                if marker not in last_user:
                    raise AssertionError(f"{case_id}: question turn missing marker {marker!r}")
                header, question, options = _parse_question_options(case_id, last_user)
                state["pending_call_id"] = f"call_question_{q_offset + 1}"
                return {
                    "tool": {
                        "id": state["pending_call_id"],
                        "name": "AskUserQuestion",
                        "arguments": {"header": header, "question": question, "options": options},
                    }
                }
            expected_id = state["pending_call_id"]
            if expected_id is None:
                raise AssertionError(f"{case_id}: unexpected question result without pending call")
            output = _match_tool_result(case_id, tool_results, expected_id)
            assert_question_answer(case_id, output, answer_type=answer_type, expected_value=expected_value)
            state["pending_call_id"] = None
            state["turn"] += 1
            return {"text": marker}

        a_offset = q_offset - len(question_turns)
        if 0 <= a_offset < len(approval_turns):
            outcome, marker = approval_turns[a_offset]
            if marker == "PRIVATE_REPORT_OK":
                users = _role_texts(body, "user")
                tasks = [text for text in users if marker in text]
                if len(tasks) != 1:
                    raise AssertionError(f"{case_id}: expected exactly one original report request")
                last_user = tasks[0]
                if "report_task" not in state:
                    state["report_task"] = last_user
                    require_tool(case_id, body, "Read")
                    path = require_match(case_id, r"Read (.+?) first\.", last_user, "report path")
                    admitted = Path(os.environ["TALOS_E2E_TMP_ROOT"]) / "steer-admitted"
                    deadline = time.monotonic() + 15
                    while not admitted.exists():
                        if time.monotonic() >= deadline:
                            raise AssertionError(f"{case_id}: steer admission timed out")
                        time.sleep(0.05)
                    return {"tool": {"id": "call_report_read", "name": "Read", "arguments": {"path": path}}}

                # Inspect both model requests, immediately before and after approval.
                steer = "Keep the report private."
                if users[-2:] != [state["report_task"], steer] or users.count(steer) != 1:
                    raise AssertionError(f"{case_id}: original request and steer must occur once in order")
                # Steer may precede Read or arrive while it runs. Preserve that
                # exact order and the prior result across the approval.
                if "report_search" not in state:
                    require_tool(case_id, body, "ToolSearch")
                    if "TodoWrite" in _offered_tool_names(body):
                        raise AssertionError(f"{case_id}: expected a deferred tool before discovery")
                    state["report_search"] = True
                    return {"tool": {"id": "call_report_search", "name": "ToolSearch", "arguments": {"query": "TodoWrite"}}}
                require_tool(case_id, body, "TodoWrite")
                pending = state["pending_call_id"]
                if pending:
                    before = state["report_messages"]
                    if body["messages"][:-2] != before or body.get("tools") != state["report_tools"]:
                        raise AssertionError(f"{case_id}: model messages or available tools changed at resume")
                    assistant, result = body["messages"][-2:]
                    if assistant["role"] != "assistant" or result["role"] != "tool":
                        raise AssertionError(f"{case_id}: expected a completed assistant/tool exchange")
                    if [call["id"] for call in assistant.get("tool_calls", [])] != [pending]:
                        raise AssertionError(f"{case_id}: missing approved assistant call")
                    tool_results = [result]
                else:
                    reads = [m for m in body["messages"] if m["role"] == "tool" and m.get("tool_call_id") == "call_report_read"]
                    _, content = assert_file_read_ok(case_id, _match_tool_result(case_id, reads, "call_report_read"))
                    if len(reads) != 1 or "PRIVATE_REPORT_17" not in content:
                        raise AssertionError(f"{case_id}: expected one report read before approval")
                    if sum(_message_text(m.get("content")).count("REPORT_REVIEW_POLICY_V1") for m in body["messages"]) != 1:
                        raise AssertionError(f"{case_id}: expected the selected Skill body exactly once")
                    state["report_messages"] = list(body["messages"])
                    state["report_tools"] = body.get("tools")
                    tool_results = []
            if not tool_results:
                require_tool(case_id, body, "Bash")
                if marker not in last_user:
                    raise AssertionError(f"{case_id}: approval turn missing marker {marker!r}")
                command = require_match(
                    case_id,
                    r"exact command:\s+(.+?)\.\s+Do not call any other tool",
                    last_user,
                    "Bash approval command",
                )
                call_id = f"call_approval_bash_{a_offset + 1}"
                if outcome == "cancel":
                    state["turn"] += 1
                else:
                    state["pending_call_id"] = call_id
                return {"tool": {"id": call_id, "name": "Bash", "arguments": {"command": command}}}
            expected_id = state["pending_call_id"]
            if expected_id is None:
                raise AssertionError(f"{case_id}: unexpected Bash approval result without pending call")
            output = _match_tool_result(case_id, tool_results, expected_id)
            if outcome == "allowOnce":
                assert_bash_ok(case_id, output)
            elif outcome == "deny":
                assert_tool_error(case_id, output, error_kind="permission_rejection", message_contains="denied")
            else:
                raise AssertionError(f"{case_id}: unsupported approval outcome {outcome!r}")
            state["pending_call_id"] = None
            state["turn"] += 1
            return {"text": marker}

        raise AssertionError(f"{case_id}: unexpected extra turn #{turn + 1}")

    def verify() -> list[str]:
        errors: list[str] = []
        if state["pending_call_id"] is not None:
            errors.append(f"{case_id}: pending tool call {state['pending_call_id']!r} never completed")
        if state["turn"] != total_turns:
            errors.append(f"{case_id}: expected {total_turns} interaction turns, got {state['turn']}")
        return errors

    return handler, verify


HANDLERS: dict[str, HandlerFactory] = {
    "13_interaction/user_action_http": lambda: _interaction_handler(
        "13_interaction/user_action_http",
        "INTERACTION_SESSION_READY",
        [
            ("selectedOption", "plan", "QUESTION_OPTION_OK"),
            ("freeForm", "Use a staged rollout", "QUESTION_OTHER_OK"),
        ],
        [
            ("allowOnce", "SANDBOX_ALLOW_ONCE_OK"),
            ("deny", "SANDBOX_DENY_OK"),
            ("cancel", "SANDBOX_CANCEL_UNUSED"),
            ("allowOnce", "PRIVATE_REPORT_OK"),
        ],
    ),
    "13_interaction/user_action_tui": lambda: _interaction_handler(
        "13_interaction/user_action_tui",
        "TUI_USER_ACTION_READY",
        [
            ("selectedOption", "now", "TUI_QUESTION_OPTION_OK"),
            ("freeForm", "Use a staged rollout", "TUI_QUESTION_OTHER_OK"),
        ],
        [("deny", "TUI_APPROVAL_DENY_OK")],
    ),
    "13_interaction/user_action_desktop": lambda: _interaction_handler(
        "13_interaction/user_action_desktop",
        "DESKTOP_INTERACTION_READY",
        [
            ("selectedOption", "now", "DESKTOP_QUESTION_OPTION_OK"),
            ("freeForm", "Use a staged rollout", "DESKTOP_QUESTION_OTHER_OK"),
        ],
        [("allowOnce", "DESKTOP_APPROVAL_OK")],
        mode_read_turns=3,
    ),
}
