"""Deterministic ACP V2 process for real SDK and execution runtime tests."""

import json
import os
from pathlib import Path
import sys

log_path = Path(sys.argv[1])
move_enabled = "--worktree-fork" in sys.argv
sessions = {}
active = set()
pending_permissions = {}
late_echo_prompts = {}
failed_imports = set()
held_replay = None
held_close = None
held_cancel = None
background_jobs = [{"type": "terminal", "terminalId": "term-1"}, {"type": "tool_call", "toolCallId": "job-1"}]
close_policy = {}
probe_count = log_path.with_suffix(".probes")


def session_path(sid):
    return log_path.with_suffix(f".{sid}.json")


def allocate():
    index = 1
    while True:
        sid = f"native-{index}"
        try:
            session_path(sid).touch(exist_ok=False)
            return sid
        except FileExistsError:
            index += 1


def persist():
    session_path(session_id).write_text(json.dumps(sessions[session_id]), encoding="utf-8")


def log(value):
    with log_path.open("a", encoding="utf-8") as output:
        output.write(json.dumps({**value, "pid": os.getpid()}) + "\n")


def send(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)


def respond(request, result):
    send({"id": request["id"], "result": result})


def update(session_id, update):
    send({"method": "session/update", "params": {"sessionId": session_id, "update": update}})


def idle(session_id, stop_reason="end_turn"):
    update(session_id, {"sessionUpdate": "state_update", "state": "idle", "stopReason": stop_reason, "background": []})


def text(session_id, message_id, value, snapshot=False):
    content = {"type": "text", "text": value}
    update(session_id, {"sessionUpdate": "agent_message" if snapshot else "agent_message_chunk", "messageId": message_id,
                        "content": [content] if snapshot else content})


def tool_image(session_id, data):
    update(session_id, {"sessionUpdate": "tool_call_update", "toolCallId": "bad", "name": "render",
                        "status": "completed", "content": [{"type": "content", "content": {
                            "type": "image", "mimeType": "image/png", "data": data}}]})


def report_watch(session_id):
    update(session_id, {"sessionUpdate": "tool_call_update", "toolCallId": "job-1", "name": "watch",
                        "status": "in_progress", "capabilities": {"cancel": {}}})
    update(session_id, {"sessionUpdate": "state_update", "state": "idle",
                        "background": [{"type": "tool_call", "toolCallId": "job-1"}]})


def options(session_id=None):
    selected = sessions.get(session_id, {}).get("model", "opaque-small")
    reasoning = sessions.get(session_id, {}).get("reasoning", "medium")
    modes = {
        "codex": ["workspace-write", "agent", "agent-full-access"],
        "claude": ["default", "auto", "bypassPermissions"],
    }.get(log_path.stem, ["default", "auto"])
    return [
        {"configId": "native-model", "name": "Model", "category": "model", "type": "select", "currentValue": selected,
         "options": [{"groupId": "fixture", "name": "Fixture models", "options": [
             {"value": "opaque-small", "name": "Small"}, {"value": "opaque-large", "name": "Large"}]}]},
        {"configId": "native-thinking", "name": "Thinking", "category": "thought_level", "type": "select", "currentValue": reasoning,
         "options": [{"value": value, "name": value.title()} for value in ["light", "medium", "high", "r7"]]},
        {"configId": "mode", "name": "Mode", "category": "mode", "type": "select",
         "currentValue": sessions.get(session_id, {}).get("mode", modes[0]),
         "options": [{"value": value, "name": value.title()} for value in modes]},
        {"configId": "native-fast", "name": "Fast", "type": "boolean",
         "currentValue": sessions.get(session_id, {}).get("fast", False)},
    ]


for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    if method is None:
        request_id = str(request["id"])
        log({"responseId": request_id, "result": request.get("result"), "error": request.get("error")})
        if request_id == "late-approval":
            assert request["result"]["outcome"]["outcome"] == "cancelled", request
            continue
        pending = pending_permissions.pop(request_id, None)
        if pending is None or "error" in request:
            continue
        session_id, message_id = pending
        if request_id.startswith("form-"):
            assert request["result"] == {"action": "accept", "content": {"color": "r"}}, request
            text(session_id, message_id, "color:r")
            idle(session_id)
            continue
        if request_id.startswith("multi-form-"):
            action = request["result"]["action"]
            payload = json.dumps(request["result"].get("content", {}), sort_keys=True, separators=(",", ":")) if action == "accept" else action
            text(session_id, message_id, "multi-form:" + payload)
            idle(session_id)
            continue
        if request_id.startswith("ask-custom-"):
            payload = json.dumps(request["result"].get("content", {}), sort_keys=True, separators=(",", ":"))
            text(session_id, message_id, "ask-custom:" + payload)
            idle(session_id)
            continue
        outcome = request.get("result", {}).get("outcome", {})
        selected = outcome.get("optionId", outcome.get("outcome", "error"))
        text(session_id, message_id, "permission:" + selected)
        idle(session_id)
        continue
    params = request.get("params", {})
    log({"method": method, "params": params})
    if method == "initialize":
        respond(request, {"protocolVersion": 2, "info": ({"name": "@agentclientprotocol/codex-acp", "version": "2.14.1"} if move_enabled else {"name": "talos-acp-fixture", "version": "1"}),
                          "capabilities": {"auth": {"status": {}}, "quota": {}, "session": {"prompt": {"image": {}, "audio": {}, "embeddedContext": {}}, "options": {}, "fork": {}, "systemPrompt": {}}}})
    elif method == "auth/status":
        signal = log_path.with_suffix(".signal")
        value = signal.read_text() if signal.exists() else None
        if value:
            signal.unlink()
        if value == "finish-cancel":
            assert held_cancel is not None
            update(held_cancel, {"sessionUpdate": "state_update", "state": "idle",
                                 "stopReason": "cancelled", "background": background_jobs})
            held_cancel = None
        if value == "flood-replay":
            for _ in range(300):
                text(held_replay["params"]["sessionId"], "earlier", "late")
        if value == "finish-replay":
            old = held_replay["params"]["sessionId"]
            update(old, {"sessionUpdate": "replay_complete"})
            idle(old)
            respond(held_replay, {"configOptions": options(old)})
        if value in ("finish-close", "fail-close"):
            if value == "finish-close":
                respond(held_close, {})
            else:
                send({"id": held_close["id"], "error": {"code": -32603, "message": "Cannot close"}})
            held_replay = held_close = None
        if value == "flood":
            old = next(iter(failed_imports))
            for _ in range(300):
                text(old, "late-noise", "late")
        if value == "release":
            old = failed_imports.pop()
            tool_image(old, "iVBORw0KGgoBAgM=")
            send({"id": "late-approval", "method": "session/request_permission", "params": {
                "sessionId": old, "title": "Stale approval", "options": [
                    {"optionId": "allow", "name": "Allow once", "kind": "allow_once"}]}})
            idle(old, "cancelled")
        if value == "withdraw-approval":
            (request_id,) = pending_permissions
            send({"method": "$/cancel_request", "params": {"requestId": request_id}})
            del pending_permissions[request_id]
        accounts = [{"active": True, "label": "OpenAI API key"}] if "--codex-key" in sys.argv else []
        respond(request, {"state": "authenticated", "accounts": accounts})
    elif method == "quota/status":
        respond(request, {"pools": [{"poolId": "plan", "state": "available",
                                     "meters": [{"meterId": "week", "window": "P7D", "usedPercent": 36.5}]}]})
    elif method == "session/options":
        assert os.path.isdir(params["cwd"]) and os.path.isabs(params["cwd"]), request
        cmds = [] if "--no-compact" in sys.argv else [{"type": "command", "name": "compact", "description": "Compact context"}]
        respond(request, {"configOptions": options(), "availableCommands": cmds})
    elif method == "session/new":
        if "--fail-new" in sys.argv:
            send({"id": request["id"], "error": {"code": -32603, "message": "SECRET_MARKER", "data": {"d": "SECRET_MARKER"}}})
            continue
        assert os.path.isdir(params["cwd"]) and os.path.isabs(params["cwd"]), request
        session_id = allocate()
        sessions[session_id] = {"cwd": params["cwd"], "model": "opaque-small", "history": []}
        active.add(session_id)
        persist()
        cmds = [] if "--no-compact" in sys.argv else [{"type": "command", "name": "compact", "description": "Compact context"}]
        respond(request, {"sessionId": session_id, "configOptions": options(session_id), "availableCommands": cmds})
    elif method == "session/fork":
        source = sessions[params["sessionId"]]
        assert move_enabled or params["cwd"] == source["cwd"]
        boundary = next(i for i, (mid, _) in enumerate(source["history"]) if "after-" + mid == params["cursorId"])
        session_id = allocate()
        sessions[session_id] = {**source, "cwd": params["cwd"], "history": source["history"][:boundary + 1]}
        active.add(session_id)
        persist()
        if move_enabled and log_path.with_suffix(".interrupt").exists():
            sys.exit(0)
        cmds = [] if "--no-compact" in sys.argv else [{"type": "command", "name": "compact", "description": "Compact context"}]
        respond(request, {"sessionId": session_id, "configOptions": options(session_id), "availableCommands": cmds})
    elif method == "session/resume":
        session_id = params["sessionId"]
        if session_path(session_id).exists():
            sessions[session_id] = json.loads(session_path(session_id).read_text(encoding="utf-8"))
        if session_id not in sessions:
            send({"id": request["id"], "error": {"code": -32001, "message": "Unknown fixture session"}})
            continue
        if sessions[session_id].get("writerBlocked"):
            send({"id": request["id"], "error": {
                "code": -32600,
                "message": "SECRET_MARKER",
                "data": {"reason": "thread_active_writer", "threadId": session_id,
                         "details": "SECRET_MARKER"},
            }})
            continue
        active.add(session_id)
        # A resumed native session can retain a long transcript independently of
        # Talos canonical history. Ordinary resume must not import that transcript.
        history = sessions[session_id]["history"]
        if not move_enabled and len(history) <= 256:
            history.extend([["retained-" + str(index), "retained native history"] for index in range(300)])
            persist()
        replay_from = params.get("replayFrom")
        if replay_from is not None:
            assert replay_from == {"type": "start"}, request
            if sessions[session_id].pop("holdReplay", False):
                held_replay = request
                continue
            for message_id, value in history:
                if value == "large-history":
                    for _ in range(8):
                        text(session_id, "earlier-message", "x" * (256 * 1024))
                text(session_id, message_id, value, snapshot=True)
                if message_id.startswith("output-"):
                    update(session_id, {"sessionUpdate": "cursor_update", "cursorId": "after-" + message_id,
                                        "capabilities": {"fork": {}}, "anchor": {
                                            "type": "agent_message", "messageId": message_id, "position": "after"}})
            update(session_id, {"sessionUpdate": "replay_complete"})
        if sessions[session_id].get("watch"):
            report_watch(session_id)
        else:
            idle(session_id)
        cmds = [] if "--no-compact" in sys.argv else [{"type": "command", "name": "compact", "description": "Compact context"}]
        respond(request, {"configOptions": options(session_id), "availableCommands": cmds})
    elif method == "session/set_config_option":
        session_id = params["sessionId"]
        assert session_id in active, request
        assert params["type"] == ("boolean" if params["configId"] == "native-fast" else "id"), request
        field = {"native-model": "model", "native-thinking": "reasoning", "native-fast": "fast",
                 "mode": "mode"}[params["configId"]]
        # A successful response can report a fallback mode for the current model.
        value = params["value"]
        sessions[session_id][field] = "edit" if log_path.stem == "native" and field == "mode" and value == "auto" else value
        persist()
        result = options(session_id)
        if field == "model" and "--partial-probe" in sys.argv:
            model_probes = int(probe_count.read_text()) + 1 if probe_count.exists() else 1
            probe_count.write_text(str(model_probes))
            if model_probes == 1:
                # Let the per-model deadline expire without blocking session/close.
                continue
            if model_probes == 3:
                result = [item for item in result if item.get("category") != "thought_level"]
        respond(request, {"configOptions": result})
    elif method == "session/prompt":
        session_id = params["sessionId"]
        assert session_id in active, request
        prompt_sequence = sessions[session_id].get("prompts", 0) + 1
        sessions[session_id]["prompts"] = prompt_sequence
        message_id = "output-" + str(prompt_sequence)
        user_id = "input-" + str(prompt_sequence)
        session = sessions[session_id]
        prompt = params["prompt"]
        value = next((block["text"] for block in reversed(prompt) if block["type"] == "text"), "rich-input")
        persist()
        if value == "crash":
            sys.exit(17)
        if value == "disconnect":
            break
        if value == "reject":
            send({"id": request["id"], "error": {"code": -32602, "message": "Prompt rejected"}})
            continue
        if value in {"before-echo", "before-echo-cancel"}:
            update(session_id, {"sessionUpdate": "state_update", "state": "running", "background": []})
            text(session_id, message_id, "before user echo")
            if value == "before-echo-cancel":
                late_echo_prompts[session_id] = (request, user_id, prompt)
                continue
            idle(session_id)
            update(session_id, {"sessionUpdate": "user_message", "messageId": user_id, "content": prompt})
            respond(request, {"messageId": user_id})
            session["history"].append([message_id, "before user echo"])
            persist()
            continue
        if value == "steer-race-input":
            idle(session_id)
            respond(request, {"messageId": user_id})
            update(session_id, {"sessionUpdate": "user_message", "messageId": user_id, "content": prompt})
            update(session_id, {"sessionUpdate": "state_update", "state": "running", "background": []})
            text(session_id, message_id, "race-steered")
            session["history"].append([message_id, "race-steered"])
            persist()
            idle(session_id)
            continue
        if value != "fast":
            respond(request, {"messageId": user_id})
        update(session_id, {"sessionUpdate": "user_message", "messageId": user_id, "content": prompt})
        if value in ("cancel-with-background", "continue-with-background"):
            update(session_id, {"sessionUpdate": "state_update", "state": "running", "background": background_jobs})
            if value == "cancel-with-background":
                held_cancel = session_id
                text(session_id, message_id, "waiting for cancellation")
            else:
                update(session_id, {"sessionUpdate": "terminal_output_chunk", "terminalId": "term-1", "data": "ZA=="})
                text(session_id, message_id, "continued")
                update(session_id, {"sessionUpdate": "state_update", "state": "idle",
                                    "stopReason": "end_turn", "background": background_jobs})
            continue
        update(session_id, {"sessionUpdate": "state_update", "state": "running", "background": []})
        if value == "bad-mime":
            failed_imports.add(session_id)
            tool_image(session_id, "JVBERi0xLjQK")
            continue
        if value == "fail-after-tools":
            update(session_id, {"sessionUpdate": "tool_call_update", "toolCallId": "z-first", "name": "read",
                                "kind": "read", "title": "SECRET_MARKER", "rawInput": {"k": "SECRET_MARKER"}, "status": "in_progress"})
            update(session_id, {"sessionUpdate": "tool_call_update", "toolCallId": "a-second", "name": "bash",
                                "kind": "execute", "title": "SECRET_MARKER", "rawInput": {"k": "SECRET_MARKER"}, "status": "failed"})
            update(session_id, {"sessionUpdate": "tool_call_update", "toolCallId": "z-first", "status": "completed"})
            update(session_id, {"sessionUpdate": "state_update", "state": "idle", "stopReason": "error", "background": [],
                                "error": {"code": -32603, "message": "SECRET_MARKER", "data": {"d": "SECRET_MARKER"}}})
            continue
        if value in ("reject-close", "defer-close"):
            close_policy[session_id] = value
        if value == "hold-replay":
            session["holdReplay"] = True
        if value == "cancel":
            text(session_id, message_id, "waiting for cancellation")
            continue
        if value in ("steer-hold", "steer-race-hold", "steer-cancel"):
            text(session_id, message_id, value + "-ok")
            continue
        if value == "multi-form":
            request_id = "multi-form-" + str(prompt_sequence)
            pending_permissions[request_id] = (session_id, message_id)
            send({"id": request_id, "method": "elicitation/create", "params": {
                "mode": "form",
                "sessionId": session_id,
                "message": "Configure service",
                "requestedSchema": {
                    "type": "object",
                    "title": "Service Setup",
                    "properties": {
                        "name": {"type": "string", "title": "Service Name", "minLength": 2, "maxLength": 20, "format": "slug"},
                        "port": {"type": "integer", "title": "Port", "minimum": 1, "maximum": 65535, "default": 8080},
                        "rate": {"type": "number", "title": "Sample Rate", "minimum": 0.0, "maximum": 1.0},
                        "tls": {"type": "boolean", "title": "Enable TLS", "default": True},
                        "scopes": {"type": "array", "title": "Scopes", "minItems": 1, "maxItems": 9999999999,
                                   "items": {"anyOf": [{"const": "read", "title": "Read"}, {"const": "write", "title": "Write"}]}},
                    },
                    "required": ["name", "port", "tls", "scopes"],
                }}})
            update(session_id, {"sessionUpdate": "state_update", "state": "requires_action", "background": []})
            continue
        if value == "ask-custom":
            request_id = "ask-custom-" + str(prompt_sequence)
            pending_permissions[request_id] = (session_id, message_id)
            send({"id": request_id, "method": "elicitation/create", "params": {
                "mode": "form",
                "sessionId": session_id,
                "message": "Select region",
                "requestedSchema": {
                    "type": "object",
                    "properties": {
                        "answer": {"type": "string", "title": "Region", "oneOf": [
                            {"const": "us", "title": "US"}, {"const": "eu", "title": "EU"}]},
                        "custom_answer": {"type": "string", "title": "Other"},
                    },
                }}})
            update(session_id, {"sessionUpdate": "state_update", "state": "requires_action", "background": []})
            continue
        if value == "/compact":
            update(session_id, {"sessionUpdate": "compaction_update", "compactionId": "c-1", "status": "in_progress"})
            update(session_id, {"sessionUpdate": "compaction_summary_chunk", "compactionId": "c-1", "content": {"type": "text", "text": "Compacted "}})
            update(session_id, {"sessionUpdate": "compaction_summary_chunk", "compactionId": "c-1", "content": {"type": "text", "text": "history"}})
            update(session_id, {"sessionUpdate": "compaction_update", "compactionId": "c-1", "status": "completed"})
            update(session_id, {"sessionUpdate": "usage_update", "used": 500, "size": 10000})
            update(session_id, {"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn",
                                "usage": {"totalTokens": 12, "inputTokens": 8, "outputTokens": 4}, "background": []})
            continue
        if value == "usage-turn":
            update(session_id, {"sessionUpdate": "usage_update", "used": 2500, "size": 8000})
            text(session_id, message_id, "usage-ok")
            session["history"].append([message_id, "usage-ok"])
            persist()
            idle(session_id)
            continue
        if value == "form":
            request_id = "form-" + str(prompt_sequence)
            pending_permissions[request_id] = (session_id, message_id)
            send({"id": request_id, "method": "elicitation/create", "params": {"mode": "form", "sessionId": session_id,
                  "message": "Choose a color", "requestedSchema": {"type": "object", "properties": {
                      "color": {"type": "string", "title": "Color", "oneOf": [
                          {"const": "r", "title": "Red"}, {"const": "b", "title": "Blue"}]}}, "required": ["color"]}}})
            update(session_id, {"sessionUpdate": "state_update", "state": "requires_action", "background": []})
            continue
        if value == "permissions":
            request_id = "permission-" + session_id + "-" + str(prompt_sequence)
            pending_permissions[request_id] = (session_id, message_id)
            send({"id": request_id, "method": "session/request_permission", "params": {"sessionId": session_id,
                  "title": "Fixture approval", "description": "Choose the exact native option.",
                  "options": [{"optionId": "reject-opaque", "name": "Reject always", "kind": "reject_always"},
                              {"optionId": "allow-opaque", "name": "Allow once", "kind": "allow_once"}]}})
            update(session_id, {"sessionUpdate": "state_update", "state": "requires_action", "background": []})
            continue
        if value == "unknown-work":
            text(session_id, message_id, "Unknown")
            update(session_id, {"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn"})
            continue
        if value == "watch":
            session["watch"] = True
            session["history"].append([message_id, "Watching"])
            persist()
            text(session_id, message_id, "Watching")
            report_watch(session_id)
            continue
        if value == "workspace-files":
            root = Path(session["cwd"])
            (root / "notes.txt").write_text("ready")
            changes = [{"operation": "add", "path": str(path)} for path in
                       [root / "notes.txt", root / "notes.txt", root / "IDENTITY.md", log_path]]
            update(session_id, {"sessionUpdate": "tool_call_update", "toolCallId": "write", "name": "Write",
                                "status": "completed", "content": [{"type": "diff", "changes": changes}]})
        if value == "background":
            update(session_id, {"sessionUpdate": "terminal_update", "terminalId": "term-1", "command": "build",
                                "capabilities": {"cancel": {}}})
            update(session_id, {"sessionUpdate": "terminal_output_chunk", "terminalId": "term-1", "data": "YQ=="})
            update(session_id, {"sessionUpdate": "tool_call_update", "toolCallId": "job-1", "name": "watch",
                                "status": "in_progress", "capabilities": {"cancel": {}}})
            text(session_id, message_id, "started")
            update(session_id, {"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn",
                                "usage": {"totalTokens": 10, "inputTokens": 6, "outputTokens": 4},
                                "background": background_jobs})
            update(session_id, {"sessionUpdate": "terminal_output_chunk", "terminalId": "term-1", "data": "Yg=="})
            continue
        if value == "snapshot":
            text(session_id, message_id, "stale")
            text(session_id, message_id, "authoritative", snapshot=True)
            text(session_id, message_id, " answer")
            value = "authoritative answer"
        elif value == "rich-input":
            value = "input:" + ",".join(block["type"] for block in prompt)
            text(session_id, message_id, value)
        else:
            text(session_id, message_id, value)
        session["history"].append([message_id, value])
        persist()
        idle(session_id)
        if value == "authoritative answer":
            update(session_id, {"sessionUpdate": "session_info_update", "title": "Native snapshot."})
            update(session_id, {"sessionUpdate": "session_info_update", "updatedAt": "2026-12-12T12:00:00Z"})
        if value == "fast":
            respond(request, {"messageId": user_id})
    elif method == "terminal/cancel":
        session_id = params["sessionId"]
        assert params["terminalId"] == "term-1"
        update(session_id, {"sessionUpdate": "terminal_update", "terminalId": "term-1", "exitStatus": {"signal": "TERM"}})
        update(session_id, {"sessionUpdate": "state_update", "state": "idle",
                            "background": [{"type": "tool_call", "toolCallId": "job-1"}]})
        respond(request, {})
    elif method == "tool_call/cancel":
        session_id = params["sessionId"]
        assert params["toolCallId"] == "job-1"
        sessions[session_id].pop("watch", None)
        persist()
        update(session_id, {"sessionUpdate": "tool_call_update", "toolCallId": "job-1", "status": "cancelled"})
        idle(session_id)
        respond(request, {})
    elif method == "session/cancel":
        session_id = params["sessionId"]
        assert session_id in active, request
        if session_id == held_cancel:
            update(session_id, {"sessionUpdate": "terminal_output_chunk", "terminalId": "term-1", "data": "Yw=="})
            continue
        if session_id in failed_imports:
            # Defer cancellation until the fixture explicitly releases it.
            continue
        for request_id, (pending_session, _) in list(pending_permissions.items()):
            if pending_session == session_id:
                send({"method": "$/cancel_request", "params": {"requestId": request_id}})
                del pending_permissions[request_id]
        idle(session_id, "cancelled")
        if session_id in late_echo_prompts:
            prompt_request, user_id, prompt = late_echo_prompts.pop(session_id)
            update(session_id, {"sessionUpdate": "user_message", "messageId": user_id, "content": prompt})
            respond(prompt_request, {"messageId": user_id})
    elif method == "session/close":
        policy = close_policy.pop(params["sessionId"], None)
        if policy:
            report_watch(params["sessionId"])
            if policy == "defer-close":
                held_close = request
            else:
                send({"id": request["id"], "error": {"code": -32603, "message": "Cannot close"}})
            continue
        if held_replay and held_replay["params"]["sessionId"] == params["sessionId"]:
            held_close = request
            continue
        active.discard(params["sessionId"])
        for request_id, (pending_session, _) in list(pending_permissions.items()):
            if pending_session == params["sessionId"]:
                del pending_permissions[request_id]
        respond(request, {})
    elif method == "$/cancel_request":
        continue
    else:
        raise AssertionError(request)
log({"event": "stdin_eof"})
