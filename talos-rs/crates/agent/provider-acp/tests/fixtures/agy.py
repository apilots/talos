"""V1-only stdio peer. No credentials, external commands or model requests."""
import json
import os
import sys
from pathlib import Path

log = Path(sys.argv[1])
pending = {}
sessions = {}
anchors = {}
edits = [
    {"type": "diff", "path": "/project/config", "oldText": "flag=off\n", "newText": "flag=on\n"},
    {"type": "diff", "path": "/project/notes", "newText": "enabled\n"},
]
failed = {}
held_load = None
steer_pending = {}


def send(**fields):
    try:
        print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)
    except BrokenPipeError:
        # The reader closed after the response. Avoid flushing pending updates
        # to the same broken pipe again during interpreter shutdown.
        with open(os.devnull, "w") as sink:
            os.dup2(sink.fileno(), sys.stdout.fileno())
        sys.exit(0)


def update(sid, kind, **fields):
    send(method="session/update", params={"sessionId": sid, "update": {"sessionUpdate": kind, **fields}})


def text(sid, value):
    update(sid, "agent_message_chunk", content={"type": "text", "text": value})


def options(session):
    return [{"id": key, "name": key.title(), "category": key, "type": "select",
             "currentValue": session[key], "options": [{"value": v, "name": v} for v in values]}
            for key, values in (("model", ("default", "opaque-small")),
                                ("mode", ("default", "accept-edits", "auto", "plan")))]


for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    params = request.get("params", {})
    sid = params.get("sessionId")
    rid = request.get("id")
    if method:
        with log.open("a") as output:
            output.write(line)
    if method == "initialize":
        if params["protocolVersion"] == 1:
            assert params["clientCapabilities"]["session"]["cursors"] == {}
            assert params["clientCapabilities"]["session"]["compaction"] == {}
            assert params["clientCapabilities"]["elicitation"]["form"] == {}
        capabilities = {"fork": {}}
        if "--close" in sys.argv:
            capabilities["close"] = {}
        send(id=rid, result={"protocolVersion": 1, "agentCapabilities": {
            "promptCapabilities": {"embeddedContext": True}, "loadSession": True, "sessionCapabilities": capabilities, "auth": {"status": {}}}})
    elif method == "auth/status":
        signal = log.with_suffix(".signal")
        value = signal.read_text() if signal.exists() else None
        if value:
            signal.unlink()
        if value == "finish-replay":
            load_id, old = held_load
            text(old, "late replay")
            send(id=load_id, result={"configOptions": options(sessions[old])})
            held_load = None
        elif value == "flood":
            old = next(iter(failed))
            for _ in range(300):
                text(old, "late")
        elif value == "release":
            old, prompt = failed.popitem()
            update(old, "tool_call_update", toolCallId="bad", status="completed",
                   content=[{"type": "content", "content": {"type": "image",
                             "mimeType": "image/png", "data": "iVBORw0KGgoBAgM="}}])
            send(id=prompt, result={"stopReason": "cancelled"})
        elif value == "finish-input":
            old, prompt = pending.popitem()
            text(old, "done")
            send(id=prompt, result={"stopReason": "end_turn"})
        elif value == "release-v1":
            old, rids = steer_pending.popitem()
            text(old, "|v1-released")
            for old_rid in rids:
                send(id=old_rid, result={"stopReason": "end_turn"})
        send(id=rid, result={"state": "authenticated"})
    elif method == "session/new":
        if "--fail-session-new" in sys.argv:
            send(id=rid, error={"code": -32603, "message": "probe read failed"})
            continue
        sid = str(len(sessions) + 1)
        sessions[sid] = {"model": "default", "mode": "default"}
        result = {"sessionId": sid, "configOptions": options(sessions[sid])}
        if "--pi-startup" in sys.argv:
            result["_meta"] = {"piAcp": {"startupInfo": "pi v1.10.0\n---\n"}}
        send(id=rid, result=result)
        if "--pi-startup" in sys.argv:
            startup = result["_meta"]["piAcp"]["startupInfo"]
            text(sid, startup if sid == "1" else startup.rstrip())
            text(sid, startup)
            text(sid, "answer")
        if "--no-compact" not in sys.argv:
            update(sid, "available_commands_update", availableCommands=[
                {"name": "compact", "description": "Compact context"}
            ])
            update(sid, "usage_update", used=0, size=10000)
    elif method == "session/close":
        del sessions[sid]
        send(id=rid, result={})
    elif method == "session/load":
        sessions.setdefault(sid, {"model": "default", "mode": "default"})
        if sessions[sid].pop("holdReplay", False):
            held_load = (rid, sid)
            continue
        text(sid, "prior answer")
        update(sid, "user_message_chunk", content={"type": "text", "text": "question"})
        text(sid, "current ")
        text(sid, "answer")
        for message in anchors.get(sid, []):
            update(sid, "agent_message_chunk", messageId=message, content={"type": "text", "text": message})
            update(sid, "cursor_update", cursorId="after-" + message, capabilities={"fork": {}},
                   anchor={"type": "agent_message", "messageId": message, "position": "after"})
            if message == "revoked":
                update(sid, "cursor_update", cursorId="after-" + message, capabilities=None)
        send(id=rid, result={"configOptions": options(sessions[sid])})
    elif method == "session/fork":
        assert params["cursorId"] == "after-exact"
        sessions["child"] = sessions[sid].copy()
        send(id=rid, result={"sessionId": "child"})
    elif method == "session/set_config_option":
        sessions[sid][params["configId"]] = params["value"]
        send(id=rid, result={"configOptions": options(sessions[sid])})
    elif method == "session/prompt":
        value = params["prompt"][0]["text"]
        assert sessions[sid]["model"] == ("default" if value == "first" else "opaque-small")
        if value == "first":
            assert sessions[sid]["mode"] == "auto"
            # Simulate an adapter that titles from a flattened prompt prefix.
            title = " ".join(block["text"] for block in params["prompt"] if block["type"] == "text")
            update(sid, "session_info_update", title=" ".join(title.split())[:80])
        if value == "hold-replay":
            sessions[sid]["holdReplay"] = True
        if value == "permissions":
            pending[sid] = rid
            update(sid, "tool_call", toolCallId="run", title="Apply edits", status="in_progress")
            # An approval-only ID has no corresponding tool completion.
            send(id=sid, method="session/request_permission", params={
                "sessionId": sid, "toolCall": {"toolCallId": "review", "title": "Edit files", "status": "pending", "content": edits},
                "options": [{"optionId": "allow-opaque", "name": "Allow", "kind": "allow_once"}]})
        elif value == "bad-mime":
            failed[sid] = rid
            update(sid, "tool_call", toolCallId="bad", title="Invalid", status="completed",
                   content=[{"type": "content", "content": {"type": "image",
                             "mimeType": "image/png", "data": "JVBERi0xLjQK"}}])
        elif value == "files":
            image = {"type": "content", "content": {"type": "image", "mimeType": "image/png",
                     "data": "iVBORw0KGgoBAgM=", "uri": "file:///not-a-grant.png"}}
            pdf = {"type": "content", "content": {"type": "resource", "resource": {
                   "uri": "https://untrusted.invalid/report", "mimeType": "application/pdf", "blob": "JVBERi0xLjQK"}}}
            link = {"type": "content", "content": {"type": "resource_link", "name": "URL", "uri": "file:///secret"}}
            update(sid, "tool_call", toolCallId="render", title="Render", status="in_progress", content=[image])
            update(sid, "tool_call_update", toolCallId="render", status="completed", content=[link, pdf, image])
            send(id=rid, result={"stopReason": "end_turn"})
        elif value in ("exact", "revoked", "latest"):
            anchors.setdefault(sid, []).append(value)
            update(sid, "agent_message_chunk", messageId=value, content={"type": "text", "text": value})
            send(id=rid, result={"stopReason": "end_turn"})
        elif value in ("before-echo-cancel", "hold-input"):
            pending[sid] = rid
            text(sid, "started")
        elif value == "multi-form":
            pending[sid] = rid
            send(id="v1-form-" + sid, method="elicitation/create", params={
                "mode": "form",
                "sessionId": sid,
                "message": "V1 form",
                "requestedSchema": {
                    "type": "object",
                    "title": "V1 Setup",
                    "properties": {
                        "email": {"type": "string", "title": "Email", "format": "email"},
                        "count": {"type": "integer", "title": "Count", "minimum": 1, "maximum": 10},
                        "agree": {"type": "boolean", "title": "Agree"},
                        "tags": {"type": "array", "title": "Tags", "minItems": 1, "items": {"type": "string", "enum": ["a", "b"]}},
                    },
                    "required": ["email", "count", "agree", "tags"],
                }})
        elif value == "ask-custom":
            pending[sid] = rid
            send(id="v1-ask-" + sid, method="elicitation/create", params={
                "mode": "form",
                "sessionId": sid,
                "message": "Select region",
                "requestedSchema": {
                    "type": "object",
                    "properties": {
                        "answer": {"type": "string", "title": "Region", "oneOf": [
                            {"const": "us", "title": "US"}, {"const": "eu", "title": "EU"}]},
                        "custom_answer": {"type": "string", "title": "Other"},
                    },
                }})
        elif value == "/compact":
            update(sid, "compaction_update", compactionId="c-v1", status="in_progress")
            update(sid, "compaction_summary_chunk", compactionId="c-v1", content={"type": "text", "text": "V1 summary"})
            update(sid, "compaction_update", compactionId="c-v1", status="completed")
            update(sid, "usage_update", used=400, size=8000)
            send(id=rid, result={"stopReason": "end_turn", "usage": {"inputTokens": 4, "outputTokens": 2, "totalTokens": 6}})
        elif value == "usage-turn":
            update(sid, "usage_update", used=1500, size=8000)
            text(sid, "v1-usage-ok")
            send(id=rid, result={"stopReason": "end_turn"})
        elif value in ("steer-v1", "steer-race-v1"):
            steer_pending.setdefault(sid, []).append(rid)
            text(sid, value)
        elif value == "steer-ok":
            first_rid = steer_pending[sid].pop(0)
            text(sid, "|v1-steered")
            send(id=first_rid, result={"stopReason": "end_turn", "usage": {"inputTokens": 2, "outputTokens": 1, "totalTokens": 3}})
            send(id=rid, result={"stopReason": "end_turn", "usage": {"inputTokens": 3, "outputTokens": 2, "totalTokens": 5}})
        elif value == "steer-error":
            first_rid = steer_pending[sid].pop(0)
            send(id=first_rid, result={"stopReason": "end_turn"})
            send(id=rid, error={"code": -32603, "message": "V1 steering failed"})
        else:
            text(sid, "answer:")
            text(sid, value)
            send(id=rid, result={"stopReason": "end_turn", "usage": {"inputTokens": 3, "outputTokens": 2, "totalTokens": 5}})
    elif method == "session/cancel":
        if sid in pending:
            send(id=pending.pop(sid), result={"stopReason": "cancelled"})
        for pending_rid in steer_pending.pop(sid, []):
            send(id=pending_rid, result={"stopReason": "cancelled"})
    elif method is None:
        rid_str = str(rid)
        if rid_str.startswith("v1-form-"):
            target_sid = rid_str.removeprefix("v1-form-")
            action = request["result"]["action"]
            payload = json.dumps(request["result"].get("content", {}), sort_keys=True, separators=(",", ":")) if action == "accept" else action
            text(target_sid, "v1-form:" + payload)
            send(id=pending.pop(target_sid), result={"stopReason": "end_turn"})
        elif rid_str.startswith("v1-ask-"):
            target_sid = rid_str.removeprefix("v1-ask-")
            payload = json.dumps(request["result"].get("content", {}), sort_keys=True, separators=(",", ":"))
            text(target_sid, "v1-ask:" + payload)
            send(id=pending.pop(target_sid), result={"stopReason": "end_turn"})
        else:
            outcome = request["result"]["outcome"]
            if outcome["outcome"] == "selected":
                update(rid, "tool_call_update", toolCallId="run", status="completed", content=edits)
                text(rid, "permission:" + outcome["optionId"])
                send(id=pending.pop(rid), result={"stopReason": "end_turn"})
    else:
        raise AssertionError(request)

if "--exit-gate" in sys.argv:
    import time
    gate = Path(sys.argv[sys.argv.index("--exit-gate") + 1])
    with log.with_suffix(".draining").open("a") as marker:
        marker.write(f"{os.getpid()}\n")
        marker.flush()
    while not gate.exists():
        time.sleep(0.01)
    with log.with_suffix(".exited").open("a") as marker:
        marker.write(f"{os.getpid()}\n")
        marker.flush()
    if "--exit-error" in sys.argv:
        sys.exit(1)
