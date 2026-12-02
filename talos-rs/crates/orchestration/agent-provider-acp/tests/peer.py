"""Deterministic ACP stdio peer used by the local Harness contract tests."""

import json
from pathlib import Path
import sys


def send(message):
    print(json.dumps({"jsonrpc": "2.0", **message}), flush=True)


def reply(request, result):
    send({"id": request["id"], "result": result})


def update_for(session_id, kind, **fields):
    send({
        "method": "session/update",
        "params": {
            "sessionId": session_id,
            "update": {"sessionUpdate": kind, **fields},
        },
    })


def update(kind, **fields):
    if fields.get("messageId") in ("answer", "thought") and current_prompt is not None:
        fields["messageId"] += ":" + current_prompt
    update_for("mock-session", kind, **fields)


def ownership_request(request_id, session_id, tool_call_id=None, method="tools/call"):
    fields = {
        "serverId": mcp_server_id,
        "requestId": request_id,
        "sessionId": session_id,
        "method": method,
        "params": {
            "_meta": {
                "io.modelcontextprotocol/protocolVersion": "2026-07-28",
                "io.modelcontextprotocol/clientCapabilities": {},
            },
        },
    }
    if tool_call_id is not None:
        fields["toolCallId"] = tool_call_id
    if method == "tools/call":
        fields["params"].update({
            "name": "AskUserQuestion",
            "arguments": {
                "header": "Invocation ownership",
                "question": "Choose the current invocation",
                "options": [
                    {"id": "a", "label": "A", "description": "Earlier turn"},
                    {"id": "b", "label": "B", "description": "Current turn"},
                ],
            },
        })
    send({"id": request_id, "method": "mcp/message", "params": fields})


def validate_trusted_setup(params):
    workspace = Path(params["cwd"]).parent
    assert params["systemPrompt"] == {
        "mode": "append",
        "content": [{"type": "text", "text": TRUSTED_CONTEXT}],
    }
    assert params["additionalDirectories"] == [
        str(workspace), str(workspace.parent / "plugin-skills"),
    ]


version = int(sys.argv[1])
rich = len(sys.argv) > 2 and sys.argv[2] == "rich"
startup = len(sys.argv) > 2 and sys.argv[2] == "startup"
mcp = len(sys.argv) > 2 and sys.argv[2] == "mcp"
trusted = len(sys.argv) > 2 and sys.argv[2] == "trusted"
trusted_unadvertised = len(sys.argv) > 2 and sys.argv[2] == "trusted-unadvertised"
trusted_dirs_unadvertised = len(sys.argv) > 2 and sys.argv[2] == "trusted-dirs-unadvertised"
trusted_setup = None
TRUSTED_CONTEXT = "Shared AGENTS guidance\nShared memory context\nInstalled skill catalog"
mcp_server_id = None
new_request = None
resumed = False
active_request = None
background = []
current_prompt = None
delayed_ack = None
current_ack = None
blocked_live = False
live_cancelled = False
timed_out_v1 = False
session_cwd = None
recovering_foreground = False
for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    params = request.get("params", {})
    if method is None and request.get("id") == "release-b-ack":
        assert request["result"]["outcome"] == {"outcome":"selected", "optionId":"allow"}
        reply(current_ack, {"messageId":"user-late-ack-b"})
        current_ack = None
    elif method is None and request.get("id") == "host-tools":
        result = request["result"]["result"]
        assert "AskUserQuestion" in [tool["name"] for tool in result["tools"]]
        send({"id":"host-call", "method":"mcp/message", "params":{"serverId":mcp_server_id, "requestId":"host-request", "sessionId":"mock-session", "toolCallId":"native-host-call", "method":"tools/call", "params":{"name":"AskUserQuestion", "arguments":{"header":"Host question", "question":"Choose a host answer", "options":[{"id":"a","label":"A","description":"First"},{"id":"b","label":"B","description":"Second"}]}, "_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28", "io.modelcontextprotocol/clientCapabilities":{}}}}})
    elif method is None and str(request.get("id", "")).startswith("ownership-"):
        identity = request["id"]
        rejected = {
            "ownership-old-root": ("ownership-old-child", "old-child", "old-child-tool", "tools/call"),
            "ownership-old-child": ("ownership-late-child", "old-child", "late-child-tool", "tools/call"),
            "ownership-late-child": ("ownership-child-list", "old-child", None, "tools/list"),
            "ownership-child-list": ("ownership-root-list", "mock-session", None, "tools/list"),
        }
        if identity in rejected:
            assert "error" in request, f"Old invocation obtained resources: {identity}"
            ownership_request(*rejected[identity])
        elif identity == "ownership-root-list":
            result = request["result"]["result"]
            assert "AskUserQuestion" in [tool["name"] for tool in result["tools"]]
            ownership_request("ownership-current-call", "mock-session", "new-root")
        else:
            assert identity == "ownership-current-call"
            result = request["result"]["result"]
            assert not result["isError"]
            assert json.loads(result["content"][0]["text"])["answer"]["optionId"] == "b"
            update("agent_message", messageId="a-answer", content=[{"type":"text", "text":"late turn A"}])
            update("tool_call_update", toolCallId="old-root", status="completed", content=[{"type":"content", "content":{"type":"text", "text":"late old tool result"}}])
            update_for("old-child", "agent_message", messageId="child-answer", content=[{"type":"text", "text":"late child result"}])
            update_for("old-child", "state_update", state="idle", background=[])
            update("tool_call_update", toolCallId="new-root", status="completed")
            update("agent_message", messageId="b-answer", content=[{"type":"text", "text":"new invocation accepted"}])
            update("state_update", state="idle", stopReason="end_turn", background=[])
    elif method is None and request.get("id") == "host-call":
        result = request["result"]["result"]
        assert not result["isError"]
        answer = json.loads(result["content"][0]["text"])
        assert answer["answer"]["optionId"] == "b"
        update("agent_message_chunk",messageId="answer",content={"type":"text","text":"host question answered"})
        update("state_update",state="idle",stopReason="end_turn")
        send({"id":"host-after-idle", "method":"mcp/message", "params":{"serverId":mcp_server_id, "requestId":"host-after-idle", "sessionId":"mock-session", "method":"tools/list", "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28", "io.modelcontextprotocol/clientCapabilities":{}}}}})
    elif method is None and request.get("id") == "host-after-idle":
        assert "error" in request
        update("notice",severity="info",title="Host tools unavailable after foreground idle")
    elif method is None and request.get("id") == "startup-url":
        assert request["result"] == {"action":"accept"}
        reply(new_request,{"sessionId":"mock-session"})
        send({"method":"elicitation/complete", "params":{"elicitationId":"startup-login"}})
    elif method is None and request.get("id") in ("form-1", "url-1"):
        action = request["result"]
        if request["id"] == "form-1":
            assert action == {"action": "accept", "content": {"count": 9223372036854775807, "enabled": False, "choice": ["b"]}}
            update("agent_message_chunk", messageId="answer", content={"type":"text", "text":"form accepted"})
            update("state_update", state="idle", stopReason="end_turn")
        else:
            assert action == {"action": "accept"}
            send({"method":"elicitation/complete", "params":{"elicitationId":"external-login"}})
    elif method is None and request.get("id") == "cancel-permission":
        assert request.get("result", {}).get("outcome", {}).get("outcome") == "cancelled" or request.get("error", {}).get("code") == -32800
        update("agent_message_chunk", messageId="answer", content={"type":"text", "text":"request cancelled"})
        update("state_update", state="idle", stopReason="end_turn")
    elif method is None and str(request.get("id", "")).startswith("background-permission-"):
        index = request["id"].rsplit("-", 1)[1]
        expected = {"outcome": "selected", "optionId": "allow"} if index == "1" else {"outcome": "cancelled"}
        assert request["result"]["outcome"] == expected
        update("terminal_output_chunk", terminalId="terminal-1", data="IQ==")
    elif method is None and request.get("id") == "permission-1":
        assert request["result"]["outcome"] == {"outcome": "selected", "optionId": "allow"}
        update("agent_message_chunk", content={"type": "text", "text": "approved"},
               **({"messageId": "answer"} if version == 2 else {}))
        if version == 2:
            update("state_update", state="idle", stopReason="end_turn")
        else:
            reply(active_request, {"stopReason": "end_turn"})
        active_request = None
    elif method == "initialize":
        assert params["protocolVersion"] >= version
        reply(request, {
            "protocolVersion": version,
            **({"info": {"name": "mock", "version": "1"}, "capabilities": {"session": {"mcp":{"acp":{}}} if mcp else {"prompt": {"image":{}, "audio":{}, "embeddedContext":{}, "skill":{}}} if rich else {"systemPrompt":{}, "additionalDirectories":{}} if trusted else {"additionalDirectories":{}} if trusted_unadvertised else {"systemPrompt":{}} if trusted_dirs_unadvertised else {}}} if version == 2 else {
                "agentCapabilities": {"loadSession": True, **({"sessionCapabilities":{"systemPrompt":{},"additionalDirectories":{}}} if trusted else {})},
            }),
        })
    elif method == "session/new":
        session_cwd = Path(params["cwd"])
        assert not trusted_unadvertised, "Unadvertised shared system prompt was silently dropped"
        assert not trusted_dirs_unadvertised, "Unadvertised additional directories were silently dropped"
        if trusted:
            validate_trusted_setup(params)
            trusted_setup = method
        assert Path(params["cwd"]).is_dir()
        if mcp:
            server, = params["mcpServers"]
            assert server["type"] == "acp" and server["name"] == "talos"
            mcp_server_id = server["serverId"]
        if startup:
            new_request = request
            send({"id":"startup-url", "method":"elicitation/create", "params":{"mode":"url", "requestId": request["id"], "message":"Start vendor connection", "elicitationId":"startup-login", "url":"https://example.com/start"}})
            continue
        reply(request, {"sessionId": "mock-session", **({"availableCommands":[{"type":"skill", "name":"native-skill", "description":"Selected host skill", "path": str(Path(params["cwd"]) / "skill" / "SKILL.md")}]} if rich else {})})
    elif method in ("session/load", "session/resume"):
        session_cwd = Path(params["cwd"])
        assert not trusted_unadvertised
        assert not trusted_dirs_unadvertised
        if trusted:
            validate_trusted_setup(params)
            trusted_setup = method
        assert params["sessionId"] == "mock-session"
        if version == 2:
            assert params["replayFrom"] == {"type": "start"}
        if (session_cwd / ".mock-running").exists():
            assert version == 2
            background = [{"type":"terminal", "terminalId":"survivor"}]
            reply(request, {})
            update("terminal_update", terminalId="survivor", command="watch", output={"data":"YWxpdmU="}, capabilities={"cancel":{}})
            update("state_update", state="running", background=background)
            update("replay_complete")
            recovering_foreground = True
            resumed = True
            continue
        update("agent_message_chunk", content={"type": "text", "text": "old output"},
               **({"messageId": "history"} if version == 2 else {}))
        reply(request, {})
        if version == 2:
            update("replay_complete")
        resumed = True
    elif method == "session/prompt":
        assert params["sessionId"] == "mock-session"
        prompt = next((block["text"] for block in params["prompt"] if block["type"] == "text"), "rich")
        if prompt != "live":
            current_prompt = prompt
        if prompt == "late-ack-a":
            assert version == 2
            delayed_ack = request
            update("state_update", state="running")
            update("agent_message", messageId="late-a", content=[{"type":"text", "text":"A awaiting acknowledgement"}])
            continue
        if prompt == "late-ack-b":
            assert version == 2 and delayed_ack is not None
            current_ack = request
            update("state_update", state="running")
            update("agent_message", messageId="late-b", content=[{"type":"text", "text":"B awaiting its own acknowledgement"}])
            send({"id":delayed_ack["id"], "error":{"code":-32603, "message":"Late acknowledgement for cancelled A"}})
            delayed_ack = None
            update("state_update", state="idle", stopReason="end_turn")
            send({"id":"release-b-ack", "method":"session/request_permission", "params":{
                "sessionId":"mock-session", "title":"Release B acknowledgement",
                "options":[{"optionId":"allow", "name":"Release current acknowledgement", "kind":"allow_once"}],
            }})
            continue
        if prompt == "v1-cancel-timeout":
            assert version == 1
            active_request = request
            timed_out_v1 = True
            update("agent_message_chunk", content={"type":"text", "text":"V1 waiting for cancellation"})
            continue
        if prompt == "v1-after-timeout":
            assert version == 1 and resumed, "V1 cancellation timeout reused the old peer"
            update("agent_message_chunk", content={"type":"text", "text":"Reloaded after cancellation timeout"})
            reply(request, {"stopReason":"end_turn"})
            continue
        if prompt in ("blocked-live-input", "queued-after-cancel"):
            raise AssertionError("Cancelled live input reached the stdio peer")
        if version == 2:
            assert params["idempotencyKey"] == ("message-live" if prompt == "live" else f"turn-{prompt}")
            reply(request, {"messageId": f"user-{prompt}"})
            if prompt != "live":
                update("state_update", state="running")
        if prompt == "lose-foreground-transport":
            (session_cwd / ".mock-running").write_text("running")
            update("agent_message", messageId="lost-foreground", content=[{"type":"text", "text":"Agent foreground continues remotely"}])
            break
        if prompt == "attempt-during-recovery":
            raise AssertionError("A running recovered foreground received a new prompt")
        if prompt == "after-recovered-cancel":
            assert resumed and not recovering_foreground and not (session_cwd / ".mock-running").exists()
            update("agent_message", messageId="after-recovery", content=[{"type":"text", "text":"Recovered foreground cancelled"}])
            update("state_update", state="idle", stopReason="end_turn", background=background)
            continue
        if trusted:
            assert trusted_setup in ("session/new", "session/resume", "session/load")
            update("agent_message_chunk", content={"type":"text", "text":f"Trusted setup accepted: {trusted_setup}"},
                   **({"messageId":f"trusted-answer:{current_prompt}"} if version == 2 else {}))
            if version == 2:
                update("state_update", state="idle", stopReason="end_turn")
            else:
                reply(request, {"stopReason":"end_turn"})
            continue
        if prompt == "blocked-live":
            assert rich and not live_cancelled
            blocked_live = True
            update("agent_message", messageId="blocked-initial", content=[{"type":"text", "text":"Waiting for live attachment"}])
            continue
        if prompt == "blocked-live-check":
            assert live_cancelled, "The cancelled V2 peer was unexpectedly replaced"
            update("agent_message", messageId="blocked-check", content=[{"type":"text", "text":"No cancelled input reached peer"}])
            update("state_update", state="idle", stopReason="end_turn")
            continue
        if prompt == "idle-root":
            update("agent_message", messageId="foreground-answer", content=[{"type":"text", "text":"foreground"}])
            update("state_update", state="idle", stopReason="end_turn")
            update("agent_message", messageId="background-answer", content=[{"type":"text", "text":"obsolete"}])
            update("agent_message", messageId="background-answer", content=[{"type":"text", "text":"complete"}])
            update("agent_message_chunk", messageId="background-answer", content={"type":"text", "text":" result"})
            update("agent_thought_chunk", messageId="background-answer", content={"type":"text", "text":"obsolete thought"})
            update("agent_thought", messageId="background-answer", content=[{"type":"text", "text":"retained reasoning"}])
            update("agent_thought", messageId="cleared-thought", content=[{"type":"text", "text":"clear this"}])
            update("agent_thought", messageId="cleared-thought", content=None)
            update("notice", severity="info", title="Idle root updates committed")
            continue
        if prompt == "ownership-a":
            assert mcp
            update("tool_call_update", toolCallId="old-root", status="in_progress")
            update("subagent_update", sessionId="old-child", state={"state":"running"})
            update_for("old-child", "tool_call_update", toolCallId="old-child-tool", status="in_progress")
            update("agent_message", messageId="a-answer", content=[{"type":"text", "text":"turn A"}])
            update("state_update", state="idle", stopReason="end_turn", background=[{"type":"tool_call", "toolCallId":"old-root"}, {"type":"subagent", "sessionId":"old-child"}])
            continue
        if prompt == "ownership-b":
            assert mcp
            update_for("old-child", "tool_call_update", toolCallId="late-child-tool", status="in_progress")
            update("tool_call_update", toolCallId="new-root", status="in_progress")
            ownership_request("ownership-old-root", "mock-session", "old-root")
            continue
        if prompt != "live":
            update("agent_message_chunk", content={"type": "text", "text": "hello "},
               **({"messageId": "answer"} if version == 2 else {}))
        if prompt == "mcp":
            assert mcp_server_id
            update("tool_call_update",toolCallId="native-host-call",title="Host question",status="in_progress")
            send({"id":"host-tools", "method":"mcp/message", "params":{"serverId":mcp_server_id, "requestId":"host-tools", "sessionId":"mock-session", "method":"tools/list", "params":{"_meta":{"io.modelcontextprotocol/protocolVersion":"2026-07-28", "io.modelcontextprotocol/clientCapabilities":{}}}}})
            continue
        if prompt == "rich":
            assert rich
            assert params["prompt"] == [
                {"type":"skill", "name":"native-skill"},
                {"type":"text", "text":"rich"},
                {"type":"resource_link", "name":"text.dat", "uri":"talos-file://text", "mimeType":"text/plain", "size":14},
                {"type":"resource", "resource":{"uri":"talos-file://text", "mimeType":"text/plain", "text":"complete file\n"}},
                {"type":"resource_link", "name":"blob.dat", "uri":"talos-file://blob", "mimeType":"application/octet-stream", "size":2},
                {"type":"resource", "resource":{"uri":"talos-file://blob", "mimeType":"application/octet-stream", "blob":"/wA="}},
                {"type":"resource_link", "name":"image.dat", "uri":"talos-file://image", "mimeType":"image/png", "size":2},
                {"type":"image", "mimeType":"image/png", "data":"iVA=", "uri":"talos-file://image"},
                {"type":"audio", "mimeType":"audio/wav", "data":"AQI="},
            ]
            update("agent_message_chunk", messageId="answer", content={"type":"text", "text":"rich accepted"})
            update("state_update", state="idle", stopReason="end_turn")
            continue
        if prompt == "elicitation":
            assert version == 2
            schema = {
                "type": "object",
                "required": ["count", "enabled", "choice"],
                "properties": {
                    "count": {"type": "integer", "minimum": 1},
                    "enabled": {"type": "boolean", "default": True},
                    "choice": {"type": "array", "minItems": 1, "items": {"type": "string", "enum": ["a", "b"]}},
                },
            }
            send({"id": "form-1", "method": "elicitation/create", "params": {
                "message": "Choose values", "mode": "form",
                "sessionId": "mock-session",
                "requestedSchema": schema,
            }})
            send({"id":"url-1", "method":"elicitation/create", "params":{"message":"Sign in", "mode":"url", "sessionId":"mock-session", "elicitationId":"external-login", "url":"https://example.com/login"}})
            continue
        if prompt == "request-cancel":
            send({"id":"cancel-permission", "method":"session/request_permission", "params":{"sessionId":"mock-session", "title":"Cancelled request", "options":[{"optionId":"allow","name":"Allow","kind":"allow_once"}]}})
            send({"method":"$/cancel_request", "params":{"requestId":"cancel-permission"}})
            continue
        if prompt == "media-output":
            image = {"type":"image", "mimeType":"image/png", "data":"AQI=", "uri":"vendor://image"}
            blocks = [
                {"type":"content", "content":image},
                {"type":"content", "content":{"type":"resource", "resource":{"uri":"vendor://blob", "mimeType":"application/octet-stream", "blob":"/wA="}}},
            ]
            if version == 2:
                update("agent_message", messageId="media", content=[image])
                update("agent_message", messageId="media", content=[{"type":"image", "mimeType":"image/png", "data":"AwQ="}])
                update("tool_call_update",toolCallId="media-tool",title="Media tool",status="in_progress",content=blocks)
                update("tool_call_update",toolCallId="media-tool",rawOutput={"kept":True})
                update("tool_call_update",toolCallId="media-tool",rawInput={"late":"input"})
                update("tool_call_update",toolCallId="media-tool",status="completed")
                update("state_update",state="idle",stopReason="end_turn")
            else:
                update("agent_message_chunk",content=image)
                update("tool_call",toolCallId="media-tool",title="Media tool",status="in_progress",content=blocks)
                update("tool_call_update",toolCallId="media-tool",rawOutput={"kept":True})
                update("tool_call_update",toolCallId="media-tool",rawInput={"late":"input"})
                update("tool_call_update",toolCallId="media-tool",status="completed")
                reply(request,{"stopReason":"end_turn"})
            continue
        if prompt == "presentation":
            update("agent_message", messageId="answer", content=[{"type":"text","text":"replacement"}])
            update("agent_message_chunk", messageId="answer", content={"type":"text","text":"!"})
            update("agent_thought_chunk", messageId="thought", content={"type":"text","text":"old thought"})
            update("agent_thought", messageId="thought", content=[{"type":"text","text":"new thought"}])
            update("plan_update", plan={"type":"markdown", "planId":"p", "content":"old plan"})
            update("plan_update", plan={"type":"items", "planId":"p", "entries":[{"content":"done", "status":"completed", "priority":"high"}]})
            update("plan_update", plan={"type":"markdown", "planId":"remove", "content":"temporary"})
            update("plan_removed", planId="remove")
            update("usage_update", used=18446744073709551615, size=18446744073709551615, cost={"amount":0.125,"currency":"credits"})
            update("notice", severity="warning", title="External notice", description="Keep details")
            update("compaction_update", compactionId="compact", summary=[{"type":"text","text":"old"}])
            update("compaction_update", compactionId="compact", summary=[{"type":"text","text":"kept"}])
            update("compaction_summary_chunk", compactionId="compact", content={"type":"text","text":" summary"})
            update("compaction_update", compactionId="compact", status="completed")
            update("state_update", state="idle", stopReason="end_turn", usage={"totalTokens":18446744073709551615,"inputTokens":10,"outputTokens":20,"cachedReadTokens":5})
            continue
        if prompt == "native-child":
            update("subagent_update", sessionId="child-1", title="Read-only parent", state={"state":"running"})
            update_for("child-1", "agent_message_chunk", messageId="answer", content={"type":"text","text":"old child"})
            update_for("child-1", "agent_message", messageId="answer", content=[{"type":"text","text":"child replacement"}])
            update_for("child-1", "agent_message_chunk", messageId="answer", content={"type":"text","text":"!"})
            update_for("child-1", "tool_call_update", toolCallId="same-id", status="in_progress", rawInput={"exact":18446744073709551615}, capabilities={"cancel":{}})
            update_for("child-1", "terminal_update", terminalId="same-id", output={"data":"Y2hpbGQ="}, capabilities={"cancel":{}})
            update_for("child-1", "subagent_update", sessionId="grandchild", title="Nested", state={"state":"idle", "background":[]})
            update_for("child-1", "state_update", state="idle", background=[{"type":"tool_call","toolCallId":"same-id"},{"type":"terminal","terminalId":"same-id"}])
            update("state_update", state="idle", stopReason="end_turn", background=[{"type":"subagent","sessionId":"child-1"}])
            continue
        if prompt == "steer":
            active_request = request
            continue
        if prompt == "live":
            assert active_request is not None
            update("agent_message_chunk", content={"type": "text", "text": "steered"}, messageId="answer")
            update("state_update", state="idle", stopReason="end_turn")
            active_request = None
            continue
        if prompt in ("background", "background-permission", "cancel-background"):
            update("tool_call_update", toolCallId="watcher", title="Watch files", status="paused", capabilities={"cancel": {}})
            update("terminal_update", terminalId="terminal-1", command="watch", capabilities={"cancel": {}}, output={"data": "b2xk"})
            update("subagent_update", sessionId="child-1", title="Research", state={"state": "running"}, capabilities={"cancel": {}})
            background = [
                {"type": "tool_call", "toolCallId": "watcher"},
                {"type": "terminal", "terminalId": "terminal-1"},
                {"type": "subagent", "sessionId": "child-1"},
            ]
            if prompt == "cancel-background":
                active_request = request
                update("state_update",state="running",background=background)
                continue
            update("state_update", state="idle", stopReason="end_turn", background=background)
            update("terminal_update", terminalId="terminal-1", output={"data": "5L2g"})
            update("terminal_output_chunk", terminalId="terminal-1", data="5aW9")
            if prompt == "background-permission":
                for index in range(1, 3):
                    send({"id": f"background-permission-{index}", "method": "session/request_permission", "params": {
                        "sessionId": "mock-session" if index == 1 else "child-1",
                        "title": f"Background permission {index}",
                        "subject": {"type": "command", "command": "write", "cwd": "/tmp"},
                        "options": [{"optionId": "allow", "name": "Allow once", "kind": "allow_once"}],
                    }})
            continue
        if prompt == "permission":
            active_request = request
            options = [
                {"optionId": "allow", "name": "Allow once", "kind": "allow_once"},
                {"optionId": "deny", "name": "Reject once", "kind": "reject_once"},
            ]
            send({"id": "permission-1", "method": "session/request_permission", "params": {
                "sessionId": "mock-session", "options": options,
                **({"title": "Write a file", "subject":{"type":"tool_call", "toolCall":{"toolCallId":"edit", "title":"Write a file", "status":"pending", "rawInput":{"path":"/tmp/example", "mode":"replace"}, "locations":[{"path":"/tmp/example", "line":3}], "content":[{"type":"diff", "changes":[{"operation":"modify", "path":"/tmp/example"}], "patch":{"format":"git_patch", "text":"-before\n+after"}}]}}} if version == 2 else {
                    "toolCall": {"toolCallId": "edit", "title": "Write a file", "status":"pending", "rawInput":{"path":"/tmp/example", "mode":"replace"}, "locations":[{"path":"/tmp/example", "line":3}], "content":[{"type":"diff", "path":"/tmp/example", "oldText":"before", "newText":"after"}]},
                }),
            }})
            if version == 2:
                update("terminal_update", terminalId="permission-terminal", command="background output")
                for _ in range(300):
                    update("terminal_output_chunk", terminalId="permission-terminal", data="YQ==")
            continue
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
        if prompt == "idle-eof":
            break
    elif method == "tool_call/cancel" and params.get("sessionId") == "child-1":
        assert params["toolCallId"] == "same-id"
        reply(request,{})
        update_for("child-1", "tool_call_update", toolCallId="same-id", status="cancelled")
        update_for("child-1", "state_update", state="idle", background=[{"type":"terminal","terminalId":"same-id"}])
    elif method == "terminal/cancel" and params.get("sessionId") == "child-1":
        assert params["terminalId"] == "same-id"
        reply(request,{})
        update_for("child-1", "terminal_update", terminalId="same-id", exitStatus={"exitCode":0})
        update_for("child-1", "state_update", state="idle", background=[])
    elif method == "tool_call/cancel":
        assert params == {"sessionId": "mock-session", "toolCallId": "watcher"}
        reply(request, {})
        update("tool_call_update", toolCallId="watcher", status="cancelled")
        background = [item for item in background if item["type"] != "tool_call"]
        update("state_update", state="idle", background=background)
    elif method == "terminal/cancel":
        assert params == {"sessionId": "mock-session", "terminalId": "terminal-1"}
        reply(request, {})
        update("terminal_update", terminalId="terminal-1", exitStatus={"signal": "SIGTERM"})
        background = [item for item in background if item["type"] != "terminal"]
        update("state_update", state="idle", background=background)
    elif method == "session/cancel" and recovering_foreground:
        assert params["sessionId"] == "mock-session"
        recovering_foreground = False
        (session_cwd / ".mock-running").unlink()
        update("state_update", state="idle", stopReason="cancelled", background=background)
        update("notice", severity="info", title="Recovered foreground cancellation observed")
    elif method == "session/cancel" and blocked_live:
        blocked_live = False
        live_cancelled = True
        update("state_update", state="idle", stopReason="cancelled")
        update("notice", severity="info", title="Blocked live cancellation received")
    elif method == "session/cancel" and delayed_ack is not None:
        update("state_update", state="idle", stopReason="cancelled")
    elif method == "session/cancel" and timed_out_v1:
        assert version == 1
    elif method == "session/cancel" and params["sessionId"] == "child-1":
        update("subagent_update", sessionId="child-1", state={"state": "idle", "background": []})
        background = [item for item in background if item["type"] != "subagent"]
        update("state_update", state="idle", background=background)
    elif method == "session/cancel":
        assert active_request is not None
        if version == 2:
            update("state_update", state="idle", stopReason="cancelled", background=background)
            if background:
                update("terminal_output_chunk",terminalId="terminal-1",data="IQ==")
        else:
            reply(active_request, {"stopReason": "cancelled"})
        active_request = None
    elif method == "session/close":
        if timed_out_v1 and active_request is not None:
            reply(active_request, {"stopReason":"end_turn"})
            active_request = None
        reply(request, {})
    else:
        raise AssertionError(f"Unexpected ACP method: {method}")
