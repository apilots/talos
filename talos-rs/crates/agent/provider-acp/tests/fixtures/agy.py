"""V1-only stdio peer. No credentials, external commands or model requests."""
import json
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


def send(**fields):
    print(json.dumps({"jsonrpc": "2.0", **fields}), flush=True)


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
        capabilities = {"fork": {}}
        if "--close" in sys.argv:
            capabilities["close"] = {}
        send(id=rid, result={"protocolVersion": 1, "agentCapabilities": {
            "promptCapabilities": {"embeddedContext": True}, "loadSession": True, "sessionCapabilities": capabilities, "auth": {"status": {}}}})
    elif method == "auth/status":
        send(id=rid, result={"state": "authenticated"})
    elif method == "session/new":
        sid = str(len(sessions) + 1)
        sessions[sid] = {"model": "default", "mode": "default"}
        send(id=rid, result={"sessionId": sid, "configOptions": options(sessions[sid])})
    elif method == "session/close":
        del sessions[sid]
        send(id=rid, result={})
    elif method == "session/load":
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
        if value == "finish-replay":
            load_id, old = held_load
            text(old, "late replay")
            send(id=load_id, result={"configOptions": options(sessions[old])})
            held_load = None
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
        elif value == "flood":
            old = next(iter(failed))
            for _ in range(300):
                text(old, "late")
            text(sid, "flooded")
            send(id=rid, result={"stopReason": "end_turn"})
        elif value == "release":
            old, prompt = failed.popitem()
            update(old, "tool_call_update", toolCallId="bad", status="completed",
                   content=[{"type": "content", "content": {"type": "image",
                             "mimeType": "image/png", "data": "iVBORw0KGgoBAgM="}}])
            send(id=prompt, result={"stopReason": "cancelled"})
            text(sid, "released")
            send(id=rid, result={"stopReason": "end_turn"})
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
        elif value == "finish-input":
            old, prompt = pending.popitem()
            text(old, "done")
            send(id=prompt, result={"stopReason": "end_turn"})
            text(sid, "released")
            send(id=rid, result={"stopReason": "end_turn"})
        elif value in ("before-echo-cancel", "hold-input"):
            pending[sid] = rid
            text(sid, "started")
        else:
            text(sid, "answer:")
            text(sid, value)
            send(id=rid, result={"stopReason": "end_turn", "usage": {"inputTokens": 3, "outputTokens": 2, "totalTokens": 5}})
    elif method == "session/cancel":
        if sid in pending:
            send(id=pending.pop(sid), result={"stopReason": "cancelled"})
    elif method is None:
        outcome = request["result"]["outcome"]
        if outcome["outcome"] == "selected":
            update(rid, "tool_call_update", toolCallId="run", status="completed", content=edits)
            text(rid, "permission:" + outcome["optionId"])
            send(id=pending.pop(rid), result={"stopReason": "end_turn"})
    else:
        raise AssertionError(request)
