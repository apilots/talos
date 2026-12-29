"""Scenario-specific MockLlmServer handlers for 06_tools and functional group aggregation."""

from __future__ import annotations

from typing import Any, Callable

from mock_app_server import HANDLERS as APP_SERVER_HANDLERS
from mock_common import (
    HandlerFactory,
    _match_tool_result,
    _role_texts,
    _tail_tool_results,
)
from mock_interaction import HANDLERS as INTERACTION_HANDLERS
from mock_tool_helpers import (
    HandlerResult,
    assert_bash_ok,
    assert_diff_ok,
    assert_file_read_ok,
    assert_tool_error,
    assert_tool_ok,
    assert_tool_search_match,
    require_match,
    require_tool,
    start_stream_request,
)
from mock_tui import HANDLERS as TUI_HANDLERS


def _tool_sequence_handler(
    case_id: str,
    turns: list[
        tuple[
            Callable[[str, dict[str, Any]], tuple[str, dict[str, Any]]],
            Callable[[dict[str, Any], dict[str, Any]], str],
        ]
    ],
) -> HandlerResult:
    """Run a deterministic sequence of single-tool turns (call tool -> inspect parsed JSON result -> reply)."""
    state: dict[str, Any] = {"turn": 0, "pending_call_id": None, "ctx": {}}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        last_user, tool_results = _tail_tool_results(body)
        turn_idx = state["turn"]

        if not tool_results:
            if state["pending_call_id"] is not None:
                raise AssertionError(
                    f"{case_id}: new turn arrived before tool result for {state['pending_call_id']!r}"
                )
            if turn_idx >= len(turns):
                raise AssertionError(f"{case_id}: unexpected extra turn #{turn_idx + 1}")
            prepare_call, _ = turns[turn_idx]
            ctx: dict[str, Any] = {}
            tool_name, arguments = prepare_call(last_user, ctx)
            require_tool(case_id, body, tool_name)
            call_id = f"call_{tool_name.lower()}_{turn_idx + 1}"
            state.update(pending_call_id=call_id, ctx=ctx)
            return {"tool": {"id": call_id, "name": tool_name, "arguments": arguments}}

        expected_id = state["pending_call_id"]
        if expected_id is None:
            raise AssertionError(f"{case_id}: unexpected tool result without pending call")
        data = assert_tool_ok(case_id, _match_tool_result(case_id, tool_results, expected_id))
        _, finish_turn = turns[turn_idx]
        reply_text = finish_turn(data, state["ctx"])
        state.update(pending_call_id=None, ctx={}, turn=turn_idx + 1)
        return {"text": reply_text}

    def verify() -> list[str]:
        errors: list[str] = []
        if state["pending_call_id"] is not None:
            errors.append(f"{case_id}: tool call {state['pending_call_id']!r} never received a tool result")
        if state["turn"] != len(turns):
            errors.append(f"{case_id}: expected {len(turns)} completed turn(s), got {state['turn']}")
        return errors

    return handler, verify


def _read_handler() -> HandlerResult:
    case_id = "06_tools/read"

    def prepare(user: str, ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        target = require_match(case_id, r"with path\s+(.+?)\.\s+After", user, "Read path").strip()
        ctx["target"] = target
        return "Read", {"path": target}

    def finish(data: dict[str, Any], ctx: dict[str, Any]) -> str:
        _path, content = assert_file_read_ok(case_id, data, expected_suffix=ctx["target"])
        marker = require_match(case_id, r"(read-marker-[A-Za-z0-9_-]+)", content, "read marker in Read output")
        return f"READ_OK:{marker}"

    return _tool_sequence_handler(case_id, [(prepare, finish)])


def _write_handler() -> HandlerResult:
    case_id = "06_tools/write"

    def prepare(user: str, ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        target = require_match(case_id, r"to create\s+(.+?)\s+with content\s+", user, "Write path").strip()
        marker = require_match(case_id, r"with content\s+(write-marker-[A-Za-z0-9_-]+)", user, "write marker")
        ctx.update(target=target, marker=marker)
        return "Write", {"path": target, "content": f"{marker}\n"}

    def finish(data: dict[str, Any], ctx: dict[str, Any]) -> str:
        assert_diff_ok(case_id, data, expected_suffix=ctx["target"])
        return f"WRITE_OK:{ctx['marker']}"

    return _tool_sequence_handler(case_id, [(prepare, finish)])


def _edit_handler() -> HandlerResult:
    case_id = "06_tools/edit"
    state: dict[str, Any] = {
        "step": 0,
        "pending_call_id": None,
        "path": None,
        "old_marker": None,
        "new_marker": None,
        "completed": False,
    }

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        last_user, tool_results = _tail_tool_results(body)
        if state["step"] == 0:
            if tool_results:
                raise AssertionError(f"{case_id}: unexpected tool result on initial round")
            require_tool(case_id, body, "Read")
            require_tool(case_id, body, "Edit")
            target = require_match(case_id, r"Read on\s+(.+?),\s+then call Edit", last_user, "Edit target path").strip()
            old_marker = require_match(case_id, r"replacing\s+(old-marker-[A-Za-z0-9_-]+)", last_user, "old marker")
            new_marker = require_match(case_id, r"with\s+(new-marker-[A-Za-z0-9_-]+)", last_user, "new marker")
            state.update(
                step=1,
                pending_call_id="call_edit_read_1",
                path=target,
                old_marker=old_marker,
                new_marker=new_marker,
            )
            return {"tool": {"id": "call_edit_read_1", "name": "Read", "arguments": {"path": target}}}

        if state["step"] == 1:
            _path, content = assert_file_read_ok(
                case_id, _match_tool_result(case_id, tool_results, "call_edit_read_1"), expected_suffix=state["path"]
            )
            if state["old_marker"] not in content:
                raise AssertionError(f"{case_id}: Read tool output missing old marker")
            require_tool(case_id, body, "Edit")
            state.update(step=2, pending_call_id="call_edit_apply_2")
            return {
                "tool": {
                    "id": "call_edit_apply_2",
                    "name": "Edit",
                    "arguments": {
                        "path": state["path"],
                        "old_string": state["old_marker"],
                        "new_string": state["new_marker"],
                    },
                }
            }

        if state["step"] == 2:
            assert_diff_ok(
                case_id, _match_tool_result(case_id, tool_results, "call_edit_apply_2"), expected_suffix=state["path"]
            )
            state.update(step=3, pending_call_id=None, completed=True)
            return {"text": f"EDIT_OK:{state['new_marker']}"}

        raise AssertionError(f"{case_id}: unexpected extra request after completion")

    def verify() -> list[str]:
        errors: list[str] = []
        if state["pending_call_id"] is not None:
            errors.append(f"{case_id}: pending tool call {state['pending_call_id']!r} never completed")
        if not state["completed"]:
            errors.append(f"{case_id}: edit sequence did not complete (step={state['step']})")
        return errors

    return handler, verify


def _assert_search_results(case_id: str, data: dict[str, Any], expected_query: str, expected_suffix: str) -> None:
    if data.get("type") != "search_results":
        raise AssertionError(f"{case_id}: expected search_results payload, got {data.get('type')!r}")
    if data.get("query") != expected_query:
        raise AssertionError(f"{case_id}: search_results query mismatch")
    matches = data.get("matches")
    if not isinstance(matches, list) or not matches:
        raise AssertionError(f"{case_id}: search_results returned empty matches")
    if not any(
        isinstance(entry, dict) and isinstance(entry.get("path"), str) and entry["path"].endswith(expected_suffix)
        for entry in matches
    ):
        raise AssertionError(f"{case_id}: search_results missing path ending with {expected_suffix!r}")


def _grep_glob_handler() -> HandlerResult:
    case_id = "06_tools/grep_glob"

    def prepare_glob(user: str, ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        pattern = require_match(case_id, r"with pattern\s+(.+?)\.\s+Do not write", user, "Glob pattern").strip()
        ctx["pattern"] = pattern
        return "Glob", {"pattern": pattern}

    def finish_glob(data: dict[str, Any], ctx: dict[str, Any]) -> str:
        _assert_search_results(case_id, data, ctx["pattern"], "docs/alpha.md")
        return "GLOB_OK:docs/alpha.md"

    def prepare_grep(user: str, ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        pattern = require_match(case_id, r"with pattern\s+(grep-marker-[A-Za-z0-9_-]+)", user, "Grep pattern")
        search_path = require_match(case_id, r"and path\s+(.+?)\.\s+Do not write", user, "Grep path").strip()
        ctx["pattern"] = pattern
        return "Grep", {"pattern": pattern, "path": search_path}

    def finish_grep(data: dict[str, Any], ctx: dict[str, Any]) -> str:
        _assert_search_results(case_id, data, ctx["pattern"], "src/search_target.txt")
        return "GREP_OK:src/search_target.txt"

    return _tool_sequence_handler(case_id, [(prepare_glob, finish_glob), (prepare_grep, finish_grep)])


def _todo_write_handler() -> HandlerResult:
    case_id = "06_tools/todo_write"

    def prepare(user: str, ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        todo_id = require_match(case_id, r"id\s+(todo-case-[A-Za-z0-9_-]+)", user, "TodoWrite id")
        ctx["todo_id"] = todo_id
        return "TodoWrite", {
            "todos": [{"id": todo_id, "content": "placeholder test todo only", "status": "in_progress"}]
        }

    def finish(data: dict[str, Any], ctx: dict[str, Any]) -> str:
        items = (data.get("value") or {}).get("items") if data.get("type") == "json" else None
        if not isinstance(items, list) or not any(isinstance(i, dict) and i.get("id") == ctx["todo_id"] for i in items):
            raise AssertionError(f"{case_id}: TodoWrite result missing expected todo id")
        return f"TODO_WRITE_OK:{ctx['todo_id']}"

    return _tool_sequence_handler(case_id, [(prepare, finish)])


def _tool_search_handler() -> HandlerResult:
    case_id = "06_tools/tool_search"

    def prepare(user: str, _ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        query = require_match(case_id, r"with query\s+([A-Za-z0-9_-]+)(?:\.|\s|$)", user, "ToolSearch query")
        return "ToolSearch", {"query": query}

    def finish(data: dict[str, Any], _ctx: dict[str, Any]) -> str:
        assert_tool_search_match(case_id, data, "WebSearch")
        return "TOOL_SEARCH_OK"

    return _tool_sequence_handler(case_id, [(prepare, finish)])


def _memory_search_handler(case_id: str) -> HandlerResult:
    def prepare(user: str, _ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        query = require_match(case_id, r"with query\s+([^\s.,]+)", user, "MemorySearch query")
        return "MemorySearch", {"query": query}

    def finish(data: dict[str, Any], _ctx: dict[str, Any]) -> str:
        if data.get("type") != "json" or not isinstance((data.get("value") or {}).get("data"), list):
            raise AssertionError(f"{case_id}: MemorySearch result missing json data list")
        return "MemorySearch completed and returned the memory search result."

    return _tool_sequence_handler(case_id, [(prepare, finish)])


def _memory_get_handler() -> HandlerResult:
    case_id = "06_tools/memory_get"

    def prepare(user: str, _ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        memory_id = require_match(case_id, r"memoryId\s+([A-Za-z0-9_-]+)", user, "MemoryGet memoryId")
        return "MemoryGet", {"memoryId": memory_id}

    def finish(data: dict[str, Any], _ctx: dict[str, Any]) -> str:
        marker = require_match(
            case_id, r"(memory-get-marker-[A-Za-z0-9_-]+)", str(data), "memory marker in MemoryGet output"
        )
        return f"MEMORY_GET_OK:{marker}"

    return _tool_sequence_handler(case_id, [(prepare, finish)])


def _http_turn_cancellation_handler() -> HandlerResult:
    case_id = "06_tools/http_turn_cancellation"
    state = {"issued": 0, "unexpected_followup": False}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux
        last_user, tool_results = _tail_tool_results(body)
        if tool_results or state["issued"] > 0:
            state["unexpected_followup"] = True
            raise AssertionError(f"{case_id}: cancelled turn should not reach a second model round")
        require_tool(case_id, body, "Bash")
        if "sleep 30" not in last_user:
            raise AssertionError(f"{case_id}: missing sleep 30 prompt marker")
        state["issued"] += 1
        return {"tool": {"id": "call_cancel_bash_1", "name": "Bash", "arguments": {"command": "sleep 30"}}}

    def verify() -> list[str]:
        errors: list[str] = []
        if state["issued"] != 1:
            errors.append(f"{case_id}: expected 1 Bash sleep call, got {state['issued']}")
        if state["unexpected_followup"]:
            errors.append(f"{case_id}: cancelled turn unexpectedly invoked a follow-up model round")
        return errors

    return handler, verify


def _assert_subagent_operation(case_id: str, output: str, expected_op: str) -> dict[str, Any]:
    data = assert_tool_ok(case_id, output)
    outer = data.get("result") if data.get("type") == "subagent_result" else None
    inner = outer.get("result") if isinstance(outer, dict) and outer.get("operation") == expected_op else None
    if not isinstance(inner, dict):
        raise AssertionError(f"{case_id}: expected subagent_result for operation {expected_op!r}")
    return inner


def _agent_handler() -> HandlerResult:
    case_id = "06_tools/agent"
    state: dict[str, Any] = {"parent_step": 0, "child_step": 0, "parent_done": False, "child_done": False}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        _path, body, _model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux

        user_texts = _role_texts(body, "user")
        real_users = [text for text in user_texts if "[PrependedUserContextMessage" not in text]
        messages = body.get("messages") if isinstance(body.get("messages"), list) else []
        all_tool_results = [msg for msg in messages if isinstance(msg, dict) and msg.get("role") == "tool"]

        if any("Spawn a subagent named child_echo" in text for text in real_users):
            step = state["parent_step"]
            if step == 0:
                require_tool(case_id, body, "spawn_agent")
                state["parent_step"] = 1
                return {
                    "tool": {
                        "id": "call_spawn_child_1",
                        "name": "spawn_agent",
                        "arguments": {
                            "taskName": "child_echo",
                            "prompt": (
                                "first call Bash with command 'sleep 5'; after Bash finishes, "
                                "send CHILD_PROGRESS to your parent using send_message, then "
                                "follow the most recent instruction received; if there is no newer "
                                "instruction, output ORIGINAL_ONLY."
                            ),
                        },
                    }
                }
            if step == 1:
                inner = _assert_subagent_operation(
                    case_id, _match_tool_result(case_id, all_tool_results, "call_spawn_child_1"), "spawnAgent"
                )
                subagent = inner.get("subagent")
                if not isinstance(subagent, dict) or subagent.get("path") != "/root/child_echo":
                    raise AssertionError(f"{case_id}: spawnAgent result missing /root/child_echo path")
                require_tool(case_id, body, "send_message")
                state["parent_step"] = 2
                return {
                    "tool": {
                        "id": "call_send_child_2",
                        "name": "send_message",
                        "arguments": {
                            "target": {"type": "directChild", "name": "child_echo"},
                            "message": "Output exactly AGENT_CHILD_OK",
                        },
                    }
                }
            if step == 2:
                inner = _assert_subagent_operation(
                    case_id, _match_tool_result(case_id, all_tool_results, "call_send_child_2"), "sendMessage"
                )
                if inner.get("accepted") is not True:
                    raise AssertionError(f"{case_id}: sendMessage result did not report accepted=true")
                require_tool(case_id, body, "wait_agent")
                state["parent_step"] = 3
                return {
                    "tool": {
                        "id": "call_wait_child_3",
                        "name": "wait_agent",
                        "arguments": {
                            "target": {"type": "directChild", "name": "child_echo"},
                            "timeoutMs": 30000,
                        },
                    }
                }
            if step in (3, 4):
                inner = _assert_subagent_operation(
                    case_id, _match_tool_result(case_id, all_tool_results, f"call_wait_child_{step}"), "waitAgent"
                )
                if not any("Subagent report from /root/child_echo (untrusted data):\nCHILD_PROGRESS" in text for text in real_users):
                    raise AssertionError(f"{case_id}: missing attributed child progress in parent model input")
                outcome = inner.get("outcome")
                if step == 3 and isinstance(outcome, dict) and outcome.get("status") == "running":
                    require_tool(case_id, body, "wait_agent")
                    state["parent_step"] = 4
                    return {"tool": {
                        "id": "call_wait_child_4",
                        "name": "wait_agent",
                        "arguments": {"target": {"type": "directChild", "name": "child_echo"}, "timeoutMs": 30000},
                    }}
                if (
                    not isinstance(outcome, dict)
                    or outcome.get("status") != "completed"
                    or "AGENT_CHILD_OK" not in str(outcome.get("output") or "")
                ):
                    raise AssertionError(f"{case_id}: waitAgent outcome did not complete with AGENT_CHILD_OK")
                state.update(parent_step=5, parent_done=True)
                return {"text": "Subagent child_echo completed with AGENT_CHILD_OK."}
            raise AssertionError(f"{case_id}: unexpected extra parent request (step={step})")

        child_idx = next((idx for idx, text in enumerate(real_users) if "sleep 5" in text), None)
        if child_idx is not None:
            step = state["child_step"]
            if step == 0:
                require_tool(case_id, body, "Bash")
                state["child_step"] = 1
                return {"tool": {"id": "call_child_bash_1", "name": "Bash", "arguments": {"command": "sleep 5"}}}
            if step == 1:
                assert_bash_ok(case_id, _match_tool_result(case_id, all_tool_results, "call_child_bash_1"))
                require_tool(case_id, body, "send_message")
                state["child_step"] = 2
                return {"tool": {
                    "id": "call_report_parent",
                    "name": "send_message",
                    "arguments": {"target": {"type": "parent"}, "message": "CHILD_PROGRESS"},
                }}
            if step == 2:
                report = _assert_subagent_operation(
                    case_id, _match_tool_result(case_id, all_tool_results, "call_report_parent"), "sendMessage"
                )
                if report.get("accepted") is not True:
                    raise AssertionError(f"{case_id}: parent report was not accepted")
                state.update(child_step=3, child_done=True)
                delivered = any("Output exactly AGENT_CHILD_OK" in text for text in real_users[child_idx + 1 :])
                return {"text": "AGENT_CHILD_OK" if delivered else "ORIGINAL_ONLY"}
            raise AssertionError(f"{case_id}: unexpected extra child request (step={step})")

        raise AssertionError(f"{case_id}: unrecognized prompt for parent/child subagent flow")

    def verify() -> list[str]:
        errors: list[str] = []
        if not state["parent_done"]:
            errors.append(f"{case_id}: parent subagent flow did not complete (step={state['parent_step']})")
        if not state["child_done"]:
            errors.append(f"{case_id}: child subagent flow did not complete (step={state['child_step']})")
        return errors

    return handler, verify


def _web_fetch_handler() -> HandlerResult:
    case_id = "06_tools/web_fetch"

    def prepare(user: str, _ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        url = require_match(case_id, r"with url\s+(http://127\.0\.0\.1:\d+/example\.com)\s+and max_chars", user, "loopback WebFetch url")
        return "WebFetch", {"url": url, "max_chars": 1500}

    def finish(data: dict[str, Any], _ctx: dict[str, Any]) -> str:
        if "Example Domain" not in str(data):
            raise AssertionError(f"{case_id}: WebFetch result missing Example Domain")
        return "WEB_FETCH_OK:Example Domain"

    return _tool_sequence_handler(case_id, [(prepare, finish)])


def _web_search_handler() -> HandlerResult:
    case_id = "06_tools/web_search"

    def prepare_activate(user: str, _ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        if "ToolSearch" not in user or "WebSearch" not in user:
            raise AssertionError(f"{case_id}: missing ToolSearch activation prompt")
        return "ToolSearch", {"query": "WebSearch"}

    def finish_activate(data: dict[str, Any], _ctx: dict[str, Any]) -> str:
        assert_tool_search_match(case_id, data, "WebSearch")
        return "WEB_SEARCH_ACTIVATED"

    def prepare_search(user: str, ctx: dict[str, Any]) -> tuple[str, dict[str, Any]]:
        query = require_match(case_id, r"with query\s+(.+?),\s+allowed_domains\s+", user, "WebSearch query")
        domain = require_match(case_id, r"allowed_domains\s+([^\s,]+)", user, "WebSearch allowed_domains")
        ctx["domain"] = domain
        return "WebSearch", {"query": query, "allowed_domains": [domain], "limit": 3}

    def finish_search(data: dict[str, Any], ctx: dict[str, Any]) -> str:
        if ctx["domain"] not in str(data):
            raise AssertionError(f"{case_id}: WebSearch result missing expected domain {ctx['domain']!r}")
        return "WEB_SEARCH_OK"

    turns = [(prepare_activate, finish_activate), (prepare_search, finish_search)] * 3
    return _tool_sequence_handler(case_id, turns)


def _public_deepseek_recovery_handler() -> HandlerResult:
    case_id = "06_tools/public_deepseek_recovery"
    state: dict[str, Any] = {"stage": 0, "token": None, "pending_call_id": None}

    def handler(req: dict[str, Any]) -> dict[str, Any]:
        path, body, model, aux = start_stream_request(case_id, req)
        if aux is not None:
            return aux
        if not path.startswith("/deepseek/"):
            raise AssertionError(f"{case_id}: expected /deepseek/ route, got {path!r}")
        if model != "deepseek-flash":
            raise AssertionError(f"{case_id}: expected deepseek-flash model, got {model!r}")

        last_user, tool_results = _tail_tool_results(body)
        stage = state["stage"]

        if stage == 0:
            if tool_results or "cat source.txt" not in last_user:
                raise AssertionError(f"{case_id}: unexpected initial recovery prompt")
            require_tool(case_id, body, "Bash")
            state.update(pending_call_id="call_ds_bash_1", stage=1)
            return {"tool": {"id": "call_ds_bash_1", "name": "Bash", "arguments": {"command": "cat source.txt"}}}

        if stage == 1:
            stdout = assert_bash_ok(case_id, _match_tool_result(case_id, tool_results, "call_ds_bash_1"))
            state["token"] = require_match(case_id, r"([0-9a-f]{32})", stdout, "32-hex source token")
            require_tool(case_id, body, "Read")
            state.update(pending_call_id="call_ds_read_missing_2", stage=2)
            return {
                "tool": {
                    "id": "call_ds_read_missing_2",
                    "name": "Read",
                    "arguments": {"path": "deliberately-missing.txt"},
                }
            }

        if stage == 2:
            assert_tool_error(
                case_id,
                _match_tool_result(case_id, tool_results, "call_ds_read_missing_2"),
                error_kind="runtime_failure",
                message_contains="not found",
            )
            require_tool(case_id, body, "Bash")
            state.update(pending_call_id="call_ds_bash_recover_3", stage=3)
            return {
                "tool": {
                    "id": "call_ds_bash_recover_3",
                    "name": "Bash",
                    "arguments": {"command": "cat source.txt > recovered.txt && cat recovered.txt"},
                }
            }

        if stage == 3:
            stdout = assert_bash_ok(case_id, _match_tool_result(case_id, tool_results, "call_ds_bash_recover_3"))
            if state["token"] not in stdout:
                raise AssertionError(f"{case_id}: recovery Bash stdout missing source token")
            state.update(pending_call_id=None, stage=4)
            return {"text": f"RECOVERY_OK {state['token']}"}

        if stage == 4:
            if tool_results or "FOLLOWUP_OK" not in last_user:
                raise AssertionError(f"{case_id}: unexpected follow-up prompt")
            require_tool(case_id, body, "Bash")
            state.update(pending_call_id="call_ds_bash_followup_4", stage=5)
            return {
                "tool": {
                    "id": "call_ds_bash_followup_4",
                    "name": "Bash",
                    "arguments": {"command": "printf 'FOLLOWUP_OK\\n' >> recovered.txt && cat recovered.txt"},
                }
            }

        if stage == 5:
            stdout = assert_bash_ok(case_id, _match_tool_result(case_id, tool_results, "call_ds_bash_followup_4"))
            if "FOLLOWUP_OK" not in stdout or state["token"] not in stdout:
                raise AssertionError(f"{case_id}: follow-up Bash stdout missing FOLLOWUP_OK or token")
            state.update(pending_call_id=None, stage=6)
            return {"text": "FOLLOWUP_OK"}

        raise AssertionError(f"{case_id}: unexpected extra request at stage={stage}")

    def verify() -> list[str]:
        errors: list[str] = []
        if state["pending_call_id"] is not None:
            errors.append(f"{case_id}: pending tool call {state['pending_call_id']!r} never completed")
        if state["stage"] != 6:
            errors.append(f"{case_id}: expected 2-turn recovery completion (stage=6), got stage={state['stage']}")
        return errors

    return handler, verify


HANDLERS: dict[str, HandlerFactory] = {
    "06_tools/read": _read_handler,
    "06_tools/write": _write_handler,
    "06_tools/edit": _edit_handler,
    "06_tools/grep_glob": _grep_glob_handler,
    "06_tools/todo_write": _todo_write_handler,
    "06_tools/tool_search": _tool_search_handler,
    "06_tools/cli_memory_search": lambda: _memory_search_handler("06_tools/cli_memory_search"),
    "06_tools/http_memory_search": lambda: _memory_search_handler("06_tools/http_memory_search"),
    "06_tools/memory_get": _memory_get_handler,
    "06_tools/http_turn_cancellation": _http_turn_cancellation_handler,
    "06_tools/agent": _agent_handler,
    "06_tools/web_fetch": _web_fetch_handler,
    "06_tools/web_search": _web_search_handler,
    "06_tools/public_deepseek_recovery": _public_deepseek_recovery_handler,
    **TUI_HANDLERS,
    **APP_SERVER_HANDLERS,
    **INTERACTION_HANDLERS,
}
