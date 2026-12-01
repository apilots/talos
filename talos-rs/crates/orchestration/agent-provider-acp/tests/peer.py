"""Deterministic ACP stdio peer used by the local Harness contract tests."""

import json
from pathlib import Path
import sys


def send(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def reply(request, result):
    send({"id": request["id"], "result": result})


def update(kind, **fields):
    send({
        "method": "session/update",
        "params": {
            "sessionId": "mock-session",
            "update": {"sessionUpdate": kind, **fields},
        },
    })


version = int(sys.argv[1])
resumed = False
active_request = None
for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    params = request.get("params", {})
    if method == "initialize":
        assert params["protocolVersion"] >= version
        reply(request, {
            "protocolVersion": version,
            **({"info": {"name": "mock", "version": "1"}, "capabilities": {"session": {}}} if version == 2 else {
                "agentCapabilities": {"loadSession": True},
            }),
        })
    elif method == "session/new":
        assert Path(params["cwd"]).is_dir()
        reply(request, {"sessionId": "mock-session"})
    elif method in ("session/load", "session/resume"):
        assert params["sessionId"] == "mock-session"
        if version == 2:
            assert params["replayFrom"] == {"type": "start"}
        update("agent_message_chunk", content={"type": "text", "text": "old output"},
               **({"messageId": "history"} if version == 2 else {}))
        reply(request, {})
        if version == 2:
            update("replay_complete")
        resumed = True
    elif method == "session/prompt":
        assert params["sessionId"] == "mock-session"
        prompt = params["prompt"][0]["text"]
        if version == 2:
            assert params["idempotencyKey"] == f"turn-{prompt}"
            reply(request, {"messageId": f"user-{prompt}"})
            update("state_update", state="running")
        update("agent_message_chunk", content={"type": "text", "text": "hello "},
               **({"messageId": "answer"} if version == 2 else {}))
        if prompt == "cancel":
            active_request = request
            continue
        if version == 2:
            update("tool_call_update", toolCallId="edit", title="Edit example", status="in_progress")
            update("tool_call_update", toolCallId="edit", status="completed", content=[{
                "type": "diff",
                "changes": [{"operation": "modify", "path": "/tmp/example"}],
            }])
        else:
            update("tool_call", toolCallId="edit", title="Edit example", status="in_progress")
            update("tool_call_update", toolCallId="edit", status="completed", content=[{
                "type": "diff", "path": "/tmp/example", "oldText": "before", "newText": "after",
            }])
        text = "again" if resumed else "world"
        update("agent_message_chunk", content={"type": "text", "text": text},
               **({"messageId": "answer"} if version == 2 else {}))
        if version == 2:
            update("state_update", state="idle", stopReason="end_turn")
        else:
            reply(request, {"stopReason": "end_turn"})
    elif method == "session/cancel":
        assert active_request is not None
        if version == 2:
            update("state_update", state="idle", stopReason="cancelled")
        else:
            reply(active_request, {"stopReason": "cancelled"})
        active_request = None
    elif method == "session/close":
        reply(request, {})
    else:
        raise AssertionError(f"Unexpected ACP method: {method}")
