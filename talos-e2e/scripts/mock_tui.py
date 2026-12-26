"""Scenario-specific MockLlmServer handlers for 08_tui."""

from __future__ import annotations

import json
import os
from pathlib import Path
from typing import Any

from mock_common import (
    HandlerFactory,
    _match_tool_result,
    _request_meta,
    _role_texts,
    _tail_tool_results,
)
from mock_tool_helpers import (
    HandlerResult,
    assert_diff_ok,
    require_match,
    require_tool,
    start_stream_request,
)

DREAM_MEMORY_MARKER = "Form Talos Dream Memory and return only valid JSON"


def _embedded_session_controls_handler() -> HandlerResult:
    case_id = "08_tui/embedded_session_controls"
    state: dict[str, Any] = {"turn": 0, "compaction_calls": 0, "initial_marker": None}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model = _request_meta(req)
        if any(DREAM_MEMORY_MARKER in text for text in _role_texts(body, "system")):
            if body.get("stream"):
                raise AssertionError(f"{case_id}: compaction request must be non-streaming")
            user_blob = "\n".join(_role_texts(body, "user"))
            if "Mode: compaction" not in user_blob:
                raise AssertionError(f"{case_id}: compaction request missing 'Mode: compaction'")
            initial_marker = state["initial_marker"]
            if not initial_marker or initial_marker not in user_blob:
                raise AssertionError(f"{case_id}: compaction transcript missing initial session marker")
            state["compaction_calls"] += 1
            return {
                "text": json.dumps(
                    {
                        "mode": "compaction",
                        "title": "Session Controls Summary",
                        "facts": ["Remembered TUI session marker"],
                        "preferences": [],
                        "open_tasks": [],
                        "risks": [],
                        "working_memory": {
                            "original_request": "Remember session marker",
                            "done": ["Initial turn completed"],
                            "in_progress": [],
                            "not_done": [],
                            "promised": [],
                            "waiting_on": [],
                            "first_next_action": "Wait for next user input",
                            "hard_facts": [],
                        },
                        "memory_candidates": [],
                    },
                    separators=(",", ":"),
                )
            }
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        user_texts = _role_texts(body, "user")
        last_user = user_texts[-1] if user_texts else ""
        if state["turn"] == 0:
            marker = require_match(case_id, r"(TUI_SESSION_CONTROLS_[A-Za-z0-9_-]+)", last_user, "initial TUI marker")
            state["initial_marker"] = marker
            state["turn"] = 1
            return {"text": f"Remembered {marker}."}
        if state["turn"] == 1:
            marker = require_match(case_id, r"(TUI_POST_CLEAR_[A-Za-z0-9_-]+)", last_user, "post-clear TUI marker")
            state["turn"] = 2
            return {"text": f"Acknowledged {marker}."}
        raise AssertionError(f"{case_id}: unexpected extra turn #{state['turn'] + 1}")

    def verify() -> list[str]:
        errors: list[str] = []
        if state["turn"] != 2:
            errors.append(f"{case_id}: expected 2 chat turns, got {state['turn']}")
        if state["compaction_calls"] < 1:
            errors.append(f"{case_id}: expected at least 1 compaction model call, got 0")
        return errors

    return handler, verify


def _minimal_calculator_html(marker: str) -> str:
    return (
        "<!doctype html>\n"
        "<html lang=\"en\">\n"
        "<head><meta charset=\"utf-8\"><title>Calculator</title></head>\n"
        "<body>\n"
        f"  <!-- {marker} -->\n"
        "  <div id=\"expr\"></div>\n"
        "  <output id=\"result\">3</output>\n"
        "  <div>\n"
        "    <button type=\"button\" onclick=\"press('1')\">1</button>\n"
        "    <button type=\"button\" onclick=\"press('+')\">+</button>\n"
        "    <button type=\"button\" onclick=\"press('2')\">2</button>\n"
        "    <button type=\"button\" onclick=\"compute()\">=</button>\n"
        "  </div>\n"
        "  <script>\n"
        "    let expr = '1+2';\n"
        "    function press(ch) { expr = (expr === '1+2' && ch === '1') ? '1' : expr + ch; document.getElementById('expr').textContent = expr; }\n"
        "    function compute() { const sum = expr.split('+').map(Number).reduce((a, b) => a + b, 0); document.getElementById('result').textContent = String(sum); }\n"
        "    compute();\n"
        "  </script>\n"
        "</body>\n"
        "</html>\n"
    )


def _validate_tui_html_target(case_id: str, raw_path: str) -> str:
    target = Path(raw_path)
    if not target.is_absolute() or target.name != "calculator.html" or target.parent.name != "tui-write-target":
        raise AssertionError(f"{case_id}: unexpected HTML write target path")
    report_dir = os.environ.get("TALOS_SCENARIO_REPORT_DIR")
    if report_dir:
        expected_parent = (Path(report_dir) / "tui-write-target").resolve()
        if target.parent.resolve() != expected_parent:
            raise AssertionError(f"{case_id}: HTML target parent does not match scenario report directory")
    return raw_path


def _embedded_write_html_handler() -> HandlerResult:
    case_id = "08_tui/embedded_write_html"
    state: dict[str, Any] = {"step": 0, "pending_call_id": None, "marker": None, "target": None}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        last_user, tool_results = _tail_tool_results(body)
        if state["step"] == 0:
            token = require_match(case_id, r"(TUI_EMBEDDED_WARMUP_OK:[A-Za-z0-9_-]+)", last_user, "warmup token")
            state["step"] = 1
            return {"text": token}
        if state["step"] == 1 and not tool_results:
            require_tool(case_id, body, "Write")
            target = require_match(
                case_id,
                r"create the absolute path\s+(.+?)\.\s+The file content",
                last_user,
                "HTML target path",
            )
            target = _validate_tui_html_target(case_id, target.strip())
            marker = require_match(case_id, r"(TUI_EMBEDDED_WRITE_[A-Za-z0-9_-]+)", last_user, "HTML marker")
            state.update(marker=marker, target=target, pending_call_id="call_tui_write_html_1", step=2)
            return {
                "tool": {
                    "id": "call_tui_write_html_1",
                    "name": "Write",
                    "arguments": {"path": target, "content": _minimal_calculator_html(marker)},
                }
            }
        if state["step"] == 2:
            output = _match_tool_result(case_id, tool_results, "call_tui_write_html_1")
            assert_diff_ok(case_id, output, expected_suffix="tui-write-target/calculator.html")
            state["pending_call_id"] = None
            state["step"] = 3
            return {"text": f"TUI_EMBEDDED_WRITE_OK:{state['marker']}"}
        raise AssertionError(f"{case_id}: unexpected request at step={state['step']}")

    def verify() -> list[str]:
        errors: list[str] = []
        if state["pending_call_id"] is not None:
            errors.append(f"{case_id}: pending Write call {state['pending_call_id']!r} never completed")
        if state["step"] != 3:
            errors.append(f"{case_id}: expected warmup + Write completion (step=3), got step={state['step']}")
        return errors

    return handler, verify


HANDLERS: dict[str, HandlerFactory] = {
    "08_tui/embedded_session_controls": _embedded_session_controls_handler,
    "08_tui/embedded_write_html": _embedded_write_html_handler,
}
