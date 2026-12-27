"""Scenario-specific MockLlmServer handlers for 09_app_server."""

from __future__ import annotations

import json
import re
from typing import Any

from mock_common import (
    MEMORY_REFLECTION_MARKER,
    HandlerFactory,
    _match_tool_result,
    _request_meta,
    _role_texts,
    _tail_tool_results,
)
from mock_tool_helpers import (
    HandlerResult,
    assert_tool_ok,
    require_match,
    require_tool,
    start_stream_request,
)


def _protocol_e2e_handler() -> HandlerResult:
    case_id = "09_app_server/protocol_e2e"
    state = {"ok_turns": 0, "sleep_calls": 0}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        last_user, tool_results = _tail_tool_results(body)
        # The queue client can steer before the first model dispatch. In that
        # order both inputs belong to the same sleep turn that it interrupts.
        tail = (body.get("messages") or [])[-2:]
        users = _role_texts({"messages": tail}, "user")
        steered_sleep = (
            len(users) == 2
            and "sleep for 30 seconds" in users[0]
            and "Use this instruction instead" in users[1]
        )
        if "sleep for 30 seconds" in last_user or steered_sleep:
            if tool_results:
                raise AssertionError(f"{case_id}: interrupted sleep turn should not reach follow-up round")
            require_tool(case_id, body, "Bash")
            state["sleep_calls"] += 1
            return {
                "tool": {
                    "id": f"call_proto_sleep_{state['sleep_calls']}",
                    "name": "Bash",
                    "arguments": {"command": "sleep 30"},
                }
            }
        if "answer with ok" in last_user:
            state["ok_turns"] += 1
            if state["ok_turns"] == 4:
                return {"text": "ok", "delay_ms": 500}
            return {"text": "ok"}
        raise AssertionError(f"{case_id}: unexpected prompt in protocol_e2e")

    def verify() -> list[str]:
        # Only replay, multi-subscriber, and turn-smoke await terminal events (3 mandatory ok turns).
        # active-turn-conflict and resource-matrix may finish after turn admission before model
        # dispatch (up to 5 ok turns), and message-queue-e2e interrupts queued turns after queue
        # mutations without awaiting model dispatch (0..2 sleep calls).
        errors: list[str] = []
        if not (3 <= state["ok_turns"] <= 5):
            errors.append(f"{case_id}: expected 3..5 'answer with ok' turns, got {state['ok_turns']}")
        if not (0 <= state["sleep_calls"] <= 2):
            errors.append(f"{case_id}: expected 0..2 Bash sleep calls for message-queue-e2e, got {state['sleep_calls']}")
        return errors

    return handler, verify


def _extract_inline_link_titles(text: str) -> list[str]:
    titles: list[str] = []
    for match in re.finditer(r'-\s+link\s+"([^"]+)"', text):
        title = match.group(1).strip()
        if len(title) >= 8 and title.lower() not in ("upvote", "hacker news") and title not in titles:
            titles.append(title)
    return titles


def _mcp_e2e_handler() -> HandlerResult:
    case_id = "09_app_server/mcp_e2e"
    state: dict[str, Any] = {
        "step": 0,
        "pending_call_id": None,
        "url": None,
        "screenshot_path": None,
        "stories": [],
        "completed": False,
    }

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        last_user, tool_results = _tail_tool_results(body)
        step = state["step"]
        if step == 0:
            require_tool(case_id, body, "ToolSearch")
            url = require_match(case_id, r"to open\s+(http://127\.0\.0\.1:\d+/news)\.\s", last_user, "loopback /news URL")
            state["url"] = url
            state["screenshot_path"] = require_match(
                case_id, r"exactly at\s+(.+?\.png)\.", last_user, "screenshot path"
            ).strip()
            state["pending_call_id"] = "call_mcp_search_nav_1"
            state["step"] = 1
            return {
                "tool": {
                    "id": "call_mcp_search_nav_1",
                    "name": "ToolSearch",
                    "arguments": {"query": "mcp__playwright__browser_navigate"},
                }
            }
        if step == 1:
            data = assert_tool_ok(case_id, _match_tool_result(case_id, tool_results, "call_mcp_search_nav_1"))
            activated = (data.get("value") or {}).get("activated_tools") or []
            if "mcp__playwright__browser_navigate" not in activated:
                raise AssertionError(f"{case_id}: ToolSearch did not activate browser_navigate")
            require_tool(case_id, body, "ToolSearch")
            state["pending_call_id"] = "call_mcp_search_shot_2"
            state["step"] = 2
            return {
                "tool": {
                    "id": "call_mcp_search_shot_2",
                    "name": "ToolSearch",
                    "arguments": {"query": "mcp__playwright__browser_take_screenshot"},
                }
            }
        if step == 2:
            data = assert_tool_ok(case_id, _match_tool_result(case_id, tool_results, "call_mcp_search_shot_2"))
            activated = (data.get("value") or {}).get("activated_tools") or []
            if "mcp__playwright__browser_take_screenshot" not in activated:
                raise AssertionError(f"{case_id}: ToolSearch did not activate browser_take_screenshot")
            require_tool(case_id, body, "mcp__playwright__browser_navigate")
            state["pending_call_id"] = "call_mcp_nav_3"
            state["step"] = 3
            return {
                "tool": {
                    "id": "call_mcp_nav_3",
                    "name": "mcp__playwright__browser_navigate",
                    "arguments": {"url": state["url"]},
                }
            }
        if step == 3:
            data = assert_tool_ok(case_id, _match_tool_result(case_id, tool_results, "call_mcp_nav_3"))
            nav_text = str(data.get("text") or "")
            if data.get("type") != "text" or state["url"] not in nav_text or "Hacker News" not in nav_text:
                raise AssertionError(f"{case_id}: browser_navigate result missing expected local Hacker News page")
            # Extract real inline link titles only; when Playwright references a .yml snapshot file,
            # the Rust client parses the snapshot directly without synthetic text titles.
            state["stories"] = _extract_inline_link_titles(nav_text)
            require_tool(case_id, body, "mcp__playwright__browser_take_screenshot")
            state["pending_call_id"] = "call_mcp_shot_4"
            state["step"] = 4
            return {
                "tool": {
                    "id": "call_mcp_shot_4",
                    "name": "mcp__playwright__browser_take_screenshot",
                    "arguments": {"filename": state["screenshot_path"]},
                }
            }
        if step == 4:
            data = assert_tool_ok(case_id, _match_tool_result(case_id, tool_results, "call_mcp_shot_4"))
            shot_text = str(data.get("text") or "")
            if data.get("type") != "text" or "hacker-news.png" not in shot_text:
                raise AssertionError(f"{case_id}: browser_take_screenshot result missing hacker-news.png")
            state["pending_call_id"] = None
            state["step"] = 5
            state["completed"] = True
            lines = state["stories"][:6]
            lines.append("playwright-mcp-called")
            return {"text": "\n".join(lines)}
        raise AssertionError(f"{case_id}: unexpected request after completion (step={step})")

    def verify() -> list[str]:
        errors: list[str] = []
        if state["pending_call_id"] is not None:
            errors.append(f"{case_id}: pending tool call {state['pending_call_id']!r} never completed")
        if not state["completed"]:
            errors.append(f"{case_id}: MCP workflow did not complete (step={state['step']})")
        return errors

    return handler, verify


def _memory_e2e_handler() -> HandlerResult:
    case_id = "09_app_server/memory_e2e"
    state: dict[str, Any] = {"turn": 0, "pending_call_id": None, "reflection_upserts": 0}

    def _extract_memory_marker(body: dict[str, Any], kind: str) -> str:
        context_text = "\n".join(_role_texts(body, "system") + _role_texts(body, "developer"))
        pattern = (
            r"fallback response marker\s+([A-Z][a-z]+\s+[A-Z][a-z]+)"
            if kind == "fallback"
            else r"stable response marker\s+([A-Z][a-z]+\s+[A-Z][a-z]+)"
        )
        return require_match(case_id, pattern, context_text, f"{kind} marker in injected MEMORY.md")

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model = _request_meta(req)
        if not body.get("stream") and any(MEMORY_REFLECTION_MARKER in text for text in _role_texts(body, "system")):
            user_blob = "\n".join(_role_texts(body, "user"))
            match = re.search(r"fallback response marker is the exact phrase '([^']+)'", user_blob)
            if match:
                marker = match.group(1)
                state["reflection_upserts"] += 1
                return {
                    "text": json.dumps(
                        {
                            "operation": "upsert_entry",
                            "entry": {
                                "key": "fallback-response-marker",
                                "section": "interaction_guidance",
                                "title": "Fallback response marker",
                                "kind": "preference",
                                "summary": f"Use fallback response marker {marker}.",
                                "why": None,
                                "apply": f"Reply with {marker} when asked for the fallback response marker.",
                                "status": None,
                                "next": None,
                            },
                        },
                        separators=(",", ":"),
                    )
                }
            return {"text": '{"operation":"noop"}'}

        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        last_user, tool_results = _tail_tool_results(body)
        turn = state["turn"]

        if tool_results:
            expected_id = state["pending_call_id"]
            if expected_id is None:
                raise AssertionError(f"{case_id}: unexpected tool result without pending call")
            assert_tool_ok(case_id, _match_tool_result(case_id, tool_results, expected_id))
            state["pending_call_id"] = None
            state["turn"] += 1
            return {"text": "Memory updated."}

        if turn == 0:
            require_tool(case_id, body, "UserWorkspaceMemoryUpdate")
            marker = require_match(case_id, r"marker '([^']+)'", last_user, "first memory marker")
            key = require_match(case_id, r"exact key '([^']+)'", last_user, "memory key")
            state["pending_call_id"] = "call_memory_upsert_1"
            return {
                "tool": {
                    "id": "call_memory_upsert_1",
                    "name": "UserWorkspaceMemoryUpdate",
                    "arguments": {
                        "operation": "upsert_entry",
                        "entry": {
                            "key": key,
                            "section": "interaction_guidance",
                            "title": "Stable response marker",
                            "kind": "preference",
                            "summary": f"Use stable response marker {marker}.",
                            "apply": f"Reply with {marker} when asked for the response marker.",
                        },
                    },
                }
            }
        if turn == 1:
            if "From User Workspace Memory" not in last_user:
                raise AssertionError(f"{case_id}: turn 2 missing memory recall prompt")
            marker = _extract_memory_marker(body, "stable")
            state["turn"] = 2
            return {"text": marker}
        if turn == 2:
            require_tool(case_id, body, "UserWorkspaceMemoryUpdate")
            key = require_match(case_id, r"replace memory key '([^']+)'", last_user, "replace memory key")
            marker = require_match(case_id, r"include '([^']+)'", last_user, "updated memory marker")
            state["pending_call_id"] = "call_memory_replace_3"
            return {
                "tool": {
                    "id": "call_memory_replace_3",
                    "name": "UserWorkspaceMemoryUpdate",
                    "arguments": {
                        "operation": "replace_entry",
                        "entry": {
                            "key": key,
                            "section": "interaction_guidance",
                            "title": "Stable response marker",
                            "kind": "preference",
                            "summary": f"Use stable response marker {marker}.",
                            "apply": f"Reply with {marker} when asked for the response marker.",
                        },
                    },
                }
            }
        if turn == 3:
            if "From User Workspace Memory" not in last_user:
                raise AssertionError(f"{case_id}: turn 4 missing updated memory recall prompt")
            context_text = "\n".join(_role_texts(body, "system") + _role_texts(body, "developer"))
            if "Cerulean Comet" in context_text:
                raise AssertionError(f"{case_id}: stale marker still present in MEMORY.md")
            marker = _extract_memory_marker(body, "stable")
            state["turn"] = 4
            return {"text": marker}
        if turn in (4, 7):
            require_tool(case_id, body, "UserWorkspaceMemoryUpdate")
            key = require_match(case_id, r"remove memory key '([^']+)'", last_user, "remove memory key")
            call_id = f"call_memory_remove_{turn + 1}"
            state["pending_call_id"] = call_id
            return {
                "tool": {
                    "id": call_id,
                    "name": "UserWorkspaceMemoryUpdate",
                    "arguments": {"operation": "remove_entry", "key": key},
                }
            }
        if turn == 5:
            if "Do not call any tool" not in last_user:
                raise AssertionError(f"{case_id}: turn 6 missing reflection prompt")
            state["turn"] = 6
            return {"text": "Acknowledged your fallback response marker preference."}
        if turn == 6:
            if "fallback response marker" not in last_user:
                raise AssertionError(f"{case_id}: turn 7 missing reflected memory recall prompt")
            marker = _extract_memory_marker(body, "fallback")
            state["turn"] = 7
            return {"text": marker}
        raise AssertionError(f"{case_id}: unexpected extra turn #{turn + 1}")

    def verify() -> list[str]:
        errors: list[str] = []
        if state["pending_call_id"] is not None:
            errors.append(f"{case_id}: pending tool call {state['pending_call_id']!r} never completed")
        if state["turn"] != 8:
            errors.append(f"{case_id}: expected 8 memory turns, got {state['turn']}")
        if state["reflection_upserts"] < 1:
            errors.append(f"{case_id}: expected at least 1 reflection upsert_entry call, got 0")
        return errors

    return handler, verify


def _skills_e2e_handler() -> HandlerResult:
    case_id = "09_app_server/skills_e2e"
    state = {"turn": 0}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        all_text = "\n".join(_role_texts(body, "system") + _role_texts(body, "user"))
        last_user = (_role_texts(body, "user") or [""])[-1]
        if state["turn"] == 0:
            if "$e2e-localizer" not in last_user:
                raise AssertionError(f"{case_id}: turn 1 missing $e2e-localizer prompt")
            if "localized-by-skill" not in all_text or "Skill chip = 技能标签" not in all_text:
                raise AssertionError(f"{case_id}: e2e-localizer skill instructions were not injected")
            state["turn"] = 1
            return {
                "text": (
                    "Skill: e2e-localizer\n"
                    "Translation: 技能标签会在权限提示出现前打开插件市场。\n"
                    "Terms: Skill chip=技能标签; Plugin marketplace=插件市场; permission prompt=权限提示\n"
                    "Check: localized-by-skill"
                )
            }
        if state["turn"] == 1:
            if "$e2e-plugin-localizer" not in last_user:
                raise AssertionError(f"{case_id}: turn 2 missing $e2e-plugin-localizer prompt")
            if "localized-by-plugin-skill" not in all_text or "Skill chip = 技能标签" not in all_text:
                raise AssertionError(f"{case_id}: e2e-plugin-localizer skill instructions were not injected")
            state["turn"] = 2
            return {
                "text": (
                    "Skill: e2e-plugin-localizer\n"
                    "Translation: 在检查权限提示前从插件市场安装技能标签。\n"
                    "Terms: Skill chip=技能标签; Plugin marketplace=插件市场; permission prompt=权限提示\n"
                    "Check: localized-by-plugin-skill"
                )
            }
        raise AssertionError(f"{case_id}: unexpected extra turn #{state['turn'] + 1}")

    def verify() -> list[str]:
        return [] if state["turn"] == 2 else [f"{case_id}: expected 2 skill turns, got {state['turn']}"]

    return handler, verify


HANDLERS: dict[str, HandlerFactory] = {
    "09_app_server/protocol_e2e": _protocol_e2e_handler,
    "09_app_server/mcp_e2e": _mcp_e2e_handler,
    "09_app_server/memory_e2e": _memory_e2e_handler,
    "09_app_server/skills_e2e": _skills_e2e_handler,
}
