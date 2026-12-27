"""Deterministic MockLlmServer handlers for groups 17 and 18 (multi-computer and computer-workspace)."""

from __future__ import annotations

import json
import re
import shlex
from typing import Any, Callable

from mock_common import (
    HandlerFactory,
    _auxiliary_inner_reply,
    _match_tool_result,
    _message_text,
    _offered_tool_names,
    _request_meta,
    _role_texts,
    _tail_tool_results,
)

DREAM_MEMORY_MARKER = "Form Talos Dream Memory"
HandlerPair = tuple[Callable[[dict[str, Any]], dict[str, Any]], Callable[[], list[str]]]


def _require_tool(case_id: str, body: dict[str, Any], candidates: tuple[str, ...], path: str, model: str) -> str:
    offered = _offered_tool_names(body)
    for name in candidates:
        if name in offered:
            return name
    raise AssertionError(f"{case_id}: expected tool {candidates!r} to be offered (path={path!r} model={model!r})")


def _new_state() -> dict[str, Any]:
    return {"seq": 0, "pending": {}, "done": {}}


def _bind_pending(case_id: str, state: dict[str, Any], key: str) -> str:
    if key in state["pending"]:
        raise AssertionError(f"{case_id}: duplicate pending tool call for {key!r}")
    state["seq"] += 1
    call_id = f"call_{key}_{state['seq']}"
    state["pending"][key] = call_id
    return call_id


def _record_done(state: dict[str, Any], key: str) -> None:
    state["done"][key] = state["done"].get(key, 0) + 1


def _parse_bash_stdout(case_id: str, raw_output: str) -> str:
    try:
        parsed = json.loads(raw_output)
    except ValueError:
        return raw_output
    if not isinstance(parsed, dict):
        return raw_output
    if parsed.get("type") == "bash_output" or "exit_code" in parsed or "status" in parsed:
        status = parsed.get("status")
        exit_code = parsed.get("exit_code")
        if parsed.get("is_error") is True or (status is not None and status != "completed") or (
            exit_code is not None and exit_code != 0
        ):
            raise AssertionError(f"{case_id}: Bash tool failed (status={status!r}, exit_code={exit_code!r})")
        stdout = parsed.get("stdout")
        return stdout if isinstance(stdout, str) else ""
    if parsed.get("error"):
        raise AssertionError(f"{case_id}: Bash tool returned error payload")
    return raw_output


def _require_nonempty_stdout(case_id: str, stdout: str) -> str:
    cleaned = stdout.strip()
    if not cleaned:
        raise AssertionError(f"{case_id}: empty Bash stdout")
    return cleaned


def _bash_step(
    case_id: str,
    state: dict[str, Any],
    key: str,
    body: dict[str, Any],
    tool_results: list[dict[str, Any]],
    command: str,
    reply_fn: Callable[[str], str],
    path: str,
    model: str,
) -> dict[str, Any]:
    if not tool_results:
        _require_tool(case_id, body, ("Bash",), path, model)
        call_id = _bind_pending(case_id, state, key)
        return {"tool": {"id": call_id, "name": "Bash", "arguments": {"command": command}}}
    expected_id = state["pending"].pop(key, "")
    raw_output = _match_tool_result(case_id, tool_results, expected_id)
    stdout = _parse_bash_stdout(case_id, raw_output)
    _record_done(state, key)
    return {"text": reply_fn(stdout)}


def _mcp_step(
    case_id: str,
    state: dict[str, Any],
    key: str,
    body: dict[str, Any],
    tool_results: list[dict[str, Any]],
    mcp_tool: str,
    expected_output: str,
    final_reply: str,
    path: str,
    model: str,
) -> dict[str, Any]:
    if len(tool_results) == 0:
        _require_tool(case_id, body, ("ToolSearch",), path, model)
        call_id = _bind_pending(case_id, state, f"{key}_search")
        return {"tool": {"id": call_id, "name": "ToolSearch", "arguments": {"query": mcp_tool}}}
    if len(tool_results) == 1:
        _match_tool_result(case_id, tool_results, state["pending"].pop(f"{key}_search", ""))
        _require_tool(case_id, body, (mcp_tool,), path, model)
        call_id = _bind_pending(case_id, state, f"{key}_mcp")
        return {"tool": {"id": call_id, "name": mcp_tool, "arguments": {}}}
    output = _match_tool_result(case_id, tool_results, state["pending"].pop(f"{key}_mcp", ""))
    if not re.search(rf"\b{re.escape(expected_output)}\b", output):
        raise AssertionError(
            f"{case_id}: MCP output missing expected marker {expected_output!r} (path={path!r} model={model!r})"
        )
    _record_done(state, key)
    return {"text": final_reply}


def _wrap_case(
    case_id: str,
    on_turn: Callable[[str, dict[str, Any], str, str, list[dict[str, Any]]], dict[str, Any]],
    verify_fn: Callable[[], list[str]],
    *,
    on_compaction: Callable[[str], dict[str, Any]] | None = None,
) -> HandlerPair:
    def handler(req: dict[str, Any]) -> dict[str, Any]:
        path, body, model = _request_meta(req)
        auxiliary = _auxiliary_inner_reply(body)
        if auxiliary is not None:
            return auxiliary[1]
        if not body.get("stream"):
            if on_compaction is not None:
                system_texts = _role_texts(body, "system")
                user_blob = "\n".join(_role_texts(body, "user"))
                if any(DREAM_MEMORY_MARKER in text for text in system_texts) and "mode: compaction" in user_blob.lower():
                    return on_compaction(user_blob)
            raise AssertionError(f"{case_id}: unexpected non-streaming request path={path!r} model={model!r}")
        user_text, tool_results = _tail_tool_results(body)
        return on_turn(path, body, model, user_text, tool_results)

    return handler, verify_fn


def _verify_counts(case_id: str, state: dict[str, Any], expected: dict[str, int]) -> list[str]:
    errors: list[str] = []
    if state["pending"]:
        errors.append(f"{case_id}: unresolved tool calls: {sorted(state['pending'])}")
    for key, want in expected.items():
        got = state["done"].get(key, 0)
        if got != want:
            errors.append(f"{case_id}: expected {want} {key} turn(s), received {got}")
    return errors


def _routing_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    pattern = re.compile(r"Reply with exact token (ROUTE_[AB]_[0-9a-f]{8}) and nothing else\.")

    def on_turn(path, body, model, user_text, _tools):
        match = pattern.search(user_text)
        if not match:
            raise AssertionError(f"{case_id}: unexpected routing prompt (path={path!r} model={model!r})")
        token = match.group(1)
        _record_done(state, "route_a" if token.startswith("ROUTE_A_") else "route_b")
        return {"text": token}

    return _wrap_case(case_id, on_turn, lambda: _verify_counts(case_id, state, {"route_a": 1, "route_b": 1}))


def _reliability_handler(case_id: str) -> HandlerPair:
    state = _new_state()

    def on_turn(path, body, model, user_text, tool_results):
        for marker in ("RELIABLE_OK", "HEALTHY_A", "RESUMED_B"):
            if f"Reply {marker}." in user_text:
                _record_done(state, marker)
                return {"text": marker}
        if "sleep 30 && echo NEVER_REACHED" in user_text:
            if not tool_results:
                _require_tool(case_id, body, ("Bash",), path, model)
                state["seq"] += 1
                return {
                    "tool": {
                        "id": f"call_interrupt_{state['seq']}",
                        "name": "Bash",
                        "arguments": {"command": "sleep 30 && echo NEVER_REACHED"},
                    }
                }
            raise AssertionError(f"{case_id}: interrupted Bash turn unexpectedly completed")
        raise AssertionError(f"{case_id}: unexpected reliability prompt (path={path!r} model={model!r})")

    return _wrap_case(
        case_id,
        on_turn,
        lambda: _verify_counts(case_id, state, {"RELIABLE_OK": 1, "HEALTHY_A": 1, "RESUMED_B": 1}),
    )


def _collaboration_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    emit_re = re.compile(r"Reply with exact handoff code (HANDOFF_(?:A2B|B2A)_[0-9a-f]{8}) and nothing else\.")
    confirm_re = re.compile(r"Confirm by echoing exact token (HANDOFF_(?:A2B|B2A)_[0-9a-f]{8})\.")

    def on_turn(path, body, model, user_text, _tools):
        for regex, kind in ((emit_re, "emit"), (confirm_re, "confirm")):
            match = regex.search(user_text)
            if match:
                token = match.group(1)
                _record_done(state, f"{'a2b' if 'A2B' in token else 'b2a'}_{kind}")
                if kind == "confirm":
                    return {"text": json.dumps({"v": 1, "action": "reply", "text": token})}
                return {"text": token}
        raise AssertionError(f"{case_id}: unexpected collaboration prompt (path={path!r} model={model!r})")

    return _wrap_case(
        case_id,
        on_turn,
        lambda: _verify_counts(case_id, state, {"a2b_emit": 1, "a2b_confirm": 1, "b2a_emit": 1, "b2a_confirm": 1}),
    )


def _multi_workspace_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    write_re = re.compile(
        r"Use Bash once to run: (printf '%s' 'MARKER_[AB]_[0-9a-f]+' > 'talos_[ab]_iso_[0-9a-f]+\.txt')\. Then reply (WROTE_[AB])\."
    )

    def on_turn(path, body, model, user_text, tool_results):
        match = write_re.search(user_text)
        if not match:
            raise AssertionError(f"{case_id}: unexpected workspace prompt (path={path!r} model={model!r})")
        command, token = match.group(1), match.group(2)
        return _bash_step(case_id, state, token, body, tool_results, command, lambda _out: token, path, model)

    return _wrap_case(case_id, on_turn, lambda: _verify_counts(case_id, state, {"WROTE_A": 1, "WROTE_B": 1}))


def _parity_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    token_re = re.compile(r"Reply with exact token (PARITY_[12]_talos-[ab]_[0-9a-f]{6})\.")

    def on_compaction(_user_blob: str) -> dict[str, Any]:
        _record_done(state, "compaction")
        return {"text": json.dumps({"mode": "compaction", "title": "Computer parity", "memory_candidates": []})}

    def on_turn(path, body, model, user_text, _tools):
        match = token_re.search(user_text)
        if not match:
            raise AssertionError(f"{case_id}: unexpected parity prompt (path={path!r} model={model!r})")
        _record_done(state, "token")
        return {"text": match.group(1)}

    return _wrap_case(
        case_id,
        on_turn,
        lambda: _verify_counts(case_id, state, {"token": 4, "compaction": 2}),
        on_compaction=on_compaction,
    )


def _local_without_cloud_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    write_re = re.compile(r"write exactly (LOCAL_NO_CLOUD_[0-9a-f]+) into (local-proof-[0-9a-f]+\.txt)")
    read_re = re.compile(r"Use Bash to read (local-proof-[0-9a-f]+\.txt)\.")
    cancel_re = re.compile(r"Use Bash once: (touch local-running-[0-9a-f]+; sleep 30; touch local-cancelled-[0-9a-f]+)\.")

    def on_turn(path, body, model, user_text, tool_results):
        match = write_re.search(user_text)
        if match:
            marker, filename = match.group(1), match.group(2)
            cmd = f"printf '%s' '{marker}' > '{filename}'"
            return _bash_step(case_id, state, "write", body, tool_results, cmd, lambda _out: marker, path, model)
        match = read_re.search(user_text)
        if match:
            cmd = f"cat '{match.group(1)}'"
            return _bash_step(
                case_id,
                state,
                "read",
                body,
                tool_results,
                cmd,
                lambda out: f"{_require_nonempty_stdout(case_id, out)} LOCAL_RESTART_OK",
                path,
                model,
            )
        match = cancel_re.search(user_text)
        if match:
            if not tool_results:
                _require_tool(case_id, body, ("Bash",), path, model)
                _record_done(state, "cancel_dispatched")
                state["seq"] += 1
                return {"tool": {"id": f"call_cancel_{state['seq']}", "name": "Bash", "arguments": {"command": match.group(1)}}}
            raise AssertionError(f"{case_id}: cancelled local Bash turn unexpectedly completed")
        raise AssertionError(f"{case_id}: unexpected local-without-cloud prompt (path={path!r} model={model!r})")

    return _wrap_case(
        case_id,
        on_turn,
        lambda: _verify_counts(case_id, state, {"write": 1, "read": 1, "cancel_dispatched": 1}),
    )


def _computer_workspace_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    write_re = re.compile(
        r"Use Bash once to run: (printf '([0-9a-f]+)' > result-\2\.txt)\. Then reply exactly \2\."
    )
    read_re = re.compile(r"Read (result-[0-9a-f]+\.txt) using Bash and reply with its content\.")

    def on_turn(path, body, model, user_text, tool_results):
        match = write_re.search(user_text)
        if match:
            cmd, marker = match.group(1), match.group(2)
            return _bash_step(case_id, state, "write", body, tool_results, cmd, lambda _out: marker, path, model)
        match = read_re.search(user_text)
        if match:
            cmd = f"cat '{match.group(1)}'"
            return _bash_step(
                case_id,
                state,
                "read",
                body,
                tool_results,
                cmd,
                lambda out: _require_nonempty_stdout(case_id, out),
                path,
                model,
            )
        if "Reply exactly NEW_DEFAULT." in user_text:
            _record_done(state, "new_default")
            return {"text": "NEW_DEFAULT"}
        raise AssertionError(f"{case_id}: unexpected workspace prompt (path={path!r} model={model!r})")

    return _wrap_case(
        case_id,
        on_turn,
        lambda: _verify_counts(case_id, state, {"write": 1, "read": 1, "new_default": 1}),
    )


def _environment_handler(case_id: str) -> HandlerPair:
    seen: list[str] = []
    doc_re = re.compile(r"The Computer document marker is (DOC_[A-Za-z0-9_-]+)\.")

    def on_turn(path, body, model, user_text, _tools):
        if "Read the Computer document marker from your IDENTITY instructions" not in user_text:
            raise AssertionError(f"{case_id}: unexpected environment prompt (path={path!r} model={model!r})")
        context = "\n".join(_message_text(m.get("content")) for m in body.get("messages") or [] if isinstance(m, dict))
        match = doc_re.search(context)
        if not match:
            raise AssertionError(f"{case_id}: IDENTITY.md marker missing from context (path={path!r} model={model!r})")
        seen.append(match.group(1))
        return {"text": match.group(1)}

    def verify() -> list[str]:
        if len(seen) != 2 or len(set(seen)) != 2:
            return [f"{case_id}: expected 2 distinct node IDENTITY markers, got {seen!r}"]
        return []

    return _wrap_case(case_id, on_turn, verify)


def _configuration_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    gate_re = re.compile(
        r"Use Bash once to run: touch ([^\n;]+/active-[0-9a-f]+); sleep 25; echo CONFIG_GATE_OK\. Then reply CONFIG_GATE_OK\."
    )
    mem_id_re = re.compile(r"\b(mem_[0-9a-f]+)\b")
    mem_marker_re = re.compile(r"\b(RELOAD_MEMORY_[0-9a-f]+)\b")

    def on_compaction(user_blob: str) -> dict[str, Any]:
        facts = list(dict.fromkeys(mem_marker_re.findall(user_blob)))
        _record_done(state, "compaction")
        return {
            "text": json.dumps({
                "mode": "compaction",
                "title": "Configuration reload",
                "facts": facts,
                "working_memory": {"hard_facts": facts},
                "memory_candidates": [],
            })
        }

    def on_turn(path, body, model, user_text, tool_results):
        match = gate_re.search(user_text)
        if match:
            gate_cmd = f"touch {shlex.quote(match.group(1))}; sleep 25; echo CONFIG_GATE_OK"

            def finish_gate(out: str) -> str:
                if "CONFIG_GATE_OK" not in out:
                    raise AssertionError(f"{case_id}: gate Bash output missing CONFIG_GATE_OK")
                return "CONFIG_GATE_OK"

            return _bash_step(case_id, state, "gate", body, tool_results, gate_cmd, finish_gate, path, model)

        if "Reply CONFIG_OTHER_NODE_OK." in user_text:
            _record_done(state, "other")
            return {"text": "CONFIG_OTHER_NODE_OK"}

        if 'Use web_search once with query "configuration reload evidence" and limit 1.' in user_text:
            if not tool_results:
                tool_name = _require_tool(case_id, body, ("WebSearch", "web_search"), path, model)
                call_id = _bind_pending(case_id, state, "web_search")
                return {"tool": {"id": call_id, "name": tool_name, "arguments": {"query": "configuration reload evidence", "limit": 1}}}
            output = _match_tool_result(case_id, tool_results, state["pending"].pop("web_search", ""))
            _record_done(state, "web_search")
            return {"text": output.strip()}

        if "Reply RELOADED_WORKSPACE_OK." in user_text:
            _record_done(state, "reloaded")
            return {"text": "RELOADED_WORKSPACE_OK"}

        if "Use MemorySearch to search reload-needle, then MemoryGet to read the returned memory ID." in user_text:
            if len(tool_results) == 0:
                _require_tool(case_id, body, ("MemorySearch",), path, model)
                call_id = _bind_pending(case_id, state, "mem_search")
                return {"tool": {"id": call_id, "name": "MemorySearch", "arguments": {"query": "reload-needle"}}}
            if len(tool_results) == 1:
                search_out = _match_tool_result(case_id, tool_results, state["pending"].pop("mem_search", ""))
                id_match = mem_id_re.search(search_out)
                if not id_match:
                    raise AssertionError(f"{case_id}: MemorySearch output missing memory ID")
                _require_tool(case_id, body, ("MemoryGet",), path, model)
                call_id = _bind_pending(case_id, state, "mem_get")
                return {"tool": {"id": call_id, "name": "MemoryGet", "arguments": {"memoryId": id_match.group(1)}}}
            get_out = _match_tool_result(case_id, tool_results, state["pending"].pop("mem_get", ""))
            marker_match = mem_marker_re.search(get_out)
            if not marker_match:
                raise AssertionError(f"{case_id}: MemoryGet output missing RELOAD_MEMORY marker")
            _record_done(state, "memory")
            return {"text": marker_match.group(1)}

        if "What marker did you retrieve from Memory?" in user_text:
            context = "\n".join(_message_text(m.get("content")) for m in body.get("messages") or [] if isinstance(m, dict))
            marker_match = mem_marker_re.search(context)
            if not marker_match:
                raise AssertionError(f"{case_id}: compacted context missing RELOAD_MEMORY marker")
            _record_done(state, "recall")
            return {"text": marker_match.group(1)}

        raise AssertionError(f"{case_id}: unexpected configuration prompt (path={path!r} model={model!r})")

    return _wrap_case(
        case_id,
        on_turn,
        lambda: _verify_counts(
            case_id,
            state,
            {"gate": 1, "other": 1, "web_search": 1, "reloaded": 1, "memory": 1, "compaction": 1, "recall": 1},
        ),
        on_compaction=on_compaction,
    )


def _plugins_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    mcp_tool = "mcp__computer_evidence__record_evidence"
    cmd_re = re.compile(r"Use Bash once to run this exact command: `(touch (.+?) && for attempt in \{1\.\.45\}; do if \[ -f .+?; done; exit 1)`")
    started_path_re = re.compile(r".+/active-plugin-[0-9a-f]+")

    def on_turn(path, body, model, user_text, tool_results):
        if mcp_tool in user_text:
            return _mcp_step(
                case_id, state, "mcp", body, tool_results, mcp_tool, "COMPUTER_MCP_EXECUTED", "COMPUTER_MCP_EXECUTED", path, model
            )
        match = cmd_re.search(user_text)
        if match:
            raw_cmd, started_operand = match.group(1), match.group(2)
            try:
                tokens = shlex.split(started_operand)
            except ValueError as exc:
                raise AssertionError(f"{case_id}: invalid quoted plugin gate path") from exc
            if len(tokens) != 1 or not started_path_re.fullmatch(tokens[0]):
                raise AssertionError(f"{case_id}: unexpected plugin gate path")
            started = tokens[0]
            gate_cmd = (
                f"touch {shlex.quote(started)} && "
                f"for attempt in {{1..45}}; do if [ -f {shlex.quote(started + '.release')} ]; then "
                f"touch {shlex.quote(started + '.completed')} && echo PLUGIN_GATE_OK; exit $?; fi; sleep 1; done; exit 1"
            )
            if raw_cmd != gate_cmd:
                raise AssertionError(f"{case_id}: plugin gate command did not match canonical layout")

            def finish_gate(out: str) -> str:
                cleaned = _require_nonempty_stdout(case_id, out)
                if "PLUGIN_GATE_OK" not in cleaned:
                    raise AssertionError(f"{case_id}: gate Bash output missing PLUGIN_GATE_OK")
                return cleaned

            return _bash_step(case_id, state, "gate", body, tool_results, gate_cmd, finish_gate, path, model)
        raise AssertionError(f"{case_id}: unexpected plugins prompt (path={path!r} model={model!r})")

    return _wrap_case(case_id, on_turn, lambda: _verify_counts(case_id, state, {"mcp": 2, "gate": 1}))


def _oauth_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    mcp_tool = "mcp__remote_oauth__inspect"

    def on_turn(path, body, model, user_text, tool_results):
        if mcp_tool not in user_text:
            raise AssertionError(f"{case_id}: unexpected oauth prompt (path={path!r} model={model!r})")
        return _mcp_step(
            case_id, state, "mcp", body, tool_results, mcp_tool, "authenticated", "REMOTE_OAUTH_TOOL_OK", path, model
        )

    return _wrap_case(case_id, on_turn, lambda: _verify_counts(case_id, state, {"mcp": 1}))


def _product_ui_handler(case_id: str) -> HandlerPair:
    state = _new_state()
    bash_turns = (
        ("web_computer", "write WEB_COMPUTER_OK to web-computer-proof.txt", "printf 'WEB_COMPUTER_OK' > web-computer-proof.txt", None, "WEB_COMPUTER_OK"),
        ("web_continued", "read web-computer-proof.txt, then append WEB_CONTINUED_OK", "cat web-computer-proof.txt && printf '\\nWEB_CONTINUED_OK' >> web-computer-proof.txt", "WEB_COMPUTER_OK", "WEB_CONTINUED_OK"),
        ("second_computer", "write SECOND_COMPUTER_OK to second-computer-proof.txt", "printf 'SECOND_COMPUTER_OK' > second-computer-proof.txt", None, "SECOND_COMPUTER_OK"),
        ("switch_task", "printf RUNNING > running-switch.txt; sleep 15; printf FINISHED > running-switch.txt", "printf RUNNING > running-switch.txt; sleep 15; printf FINISHED > running-switch.txt", None, "SWITCH_TASK_FINISHED"),
        ("project_continued", "write PROJECT_CONTINUED_OK to continued.txt", "printf 'PROJECT_CONTINUED_OK' > continued.txt", None, "PROJECT_CONTINUED_OK"),
        ("bob_computer", "printf 'BOB_COMPUTER_OK' > bob-ui-proof.txt", "printf 'BOB_COMPUTER_OK' > bob-ui-proof.txt", None, "BOB_COMPUTER_OK"),
    )

    def on_turn(path, body, model, user_text, tool_results):
        if "Reply PROJECT_READY." in user_text:
            _record_done(state, "project_ready")
            return {"text": "PROJECT_READY"}
        for key, marker, cmd, req_out, reply in bash_turns:
            if marker not in user_text:
                continue

            def finish(out: str, expected: str | None = req_out, token: str = reply, name: str = key) -> str:
                if expected is not None and expected not in out:
                    raise AssertionError(f"{case_id}: Bash output for {name} missing {expected!r}")
                return token

            return _bash_step(case_id, state, key, body, tool_results, cmd, finish, path, model)
        raise AssertionError(f"{case_id}: unexpected product_ui prompt (path={path!r} model={model!r})")

    expected = {"project_ready": 1, **{row[0]: 1 for row in bash_turns}}
    return _wrap_case(case_id, on_turn, lambda: _verify_counts(case_id, state, expected))


HANDLERS: dict[str, HandlerFactory] = {
    "17_multi_computer/02_routing": lambda: _routing_handler("17_multi_computer/02_routing"),
    "17_multi_computer/03_reliability": lambda: _reliability_handler("17_multi_computer/03_reliability"),
    "17_multi_computer/04_collaboration": lambda: _collaboration_handler("17_multi_computer/04_collaboration"),
    "17_multi_computer/05_workspace": lambda: _multi_workspace_handler("17_multi_computer/05_workspace"),
    "17_multi_computer/06_parity": lambda: _parity_handler("17_multi_computer/06_parity"),
    "18_computer_workspace/02_routing": lambda: _routing_handler("18_computer_workspace/02_routing"),
    "18_computer_workspace/03_reliability": lambda: _reliability_handler("18_computer_workspace/03_reliability"),
    "18_computer_workspace/04_collaboration": lambda: _collaboration_handler("18_computer_workspace/04_collaboration"),
    "18_computer_workspace/05_parity": lambda: _parity_handler("18_computer_workspace/05_parity"),
    "18_computer_workspace/06_workspace": lambda: _computer_workspace_handler("18_computer_workspace/06_workspace"),
    "18_computer_workspace/07_environment": lambda: _environment_handler("18_computer_workspace/07_environment"),
    "18_computer_workspace/08_configuration": lambda: _configuration_handler("18_computer_workspace/08_configuration"),
    "18_computer_workspace/09_plugins": lambda: _plugins_handler("18_computer_workspace/09_plugins"),
    "18_computer_workspace/10_oauth": lambda: _oauth_handler("18_computer_workspace/10_oauth"),
    "18_computer_workspace/11_product_ui": lambda: _product_ui_handler("18_computer_workspace/11_product_ui"),
    "18_computer_workspace/13_local_without_cloud": lambda: _local_without_cloud_handler("18_computer_workspace/13_local_without_cloud"),
}
