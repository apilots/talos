"""Official-shape native management fixture with no vendor or credential access."""

import json
from pathlib import Path
import sys


def send(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)


def reply(request, result):
    send({"id": request["id"], "result": result})


def error(request, code):
    send({"id": request["id"], "error": {"code": code, "message": "Fixture rejection"}})


def update(session_id, kind, **fields):
    send({"method": "session/update", "params": {
        "sessionId": session_id, "update": {"sessionUpdate": kind, **fields},
    }})


def options():
    return [
        {"configId": "opaque-selector", "name": "Vendor model", "category": "model" if profile == "selection" else "_custom", "type": "select", "currentValue": selected,
         "options": [{"groupId": "recommended", "name": "Recommended", "options": [
             {"value": "exact-a", "name": "First", "description": "First choice"},
             {"value": "exact-b", "name": "Second"},
             *([{"value": "exact-c", "name": "Third"}] if profile == "selection" else []),
         ]}]},
        {"configId": "toggle", "name": "Toggle", "type": "boolean", "currentValue": enabled},
        *([{"configId": "thought-selector", "name": "Reasoning", "category": "thought_level", "type": "select", "currentValue": thought,
            "options": [{"value": "low", "name": "Low"}, {"value": "high", "name": "High"}]}] if profile == "selection" else []),
    ]


def setup(request, session_id, replay=False):
    global selected, enabled, thought
    if profile == "selection" and request["method"] == "session/resume":
        saved = json.loads((Path(request["params"]["cwd"]) / "native-selection.json").read_text())
        selected, thought = saved["selected"], saved["thought"]
    initial = request["params"].get("configOptions", [])
    if len({value["configId"] for value in initial}) != len(initial):
        error(request, -32602)
        return
    for value in initial:
        if value["configId"] == "opaque-selector" and value["type"] == "id" and value["value"] in ["exact-a", "exact-b"]:
            selected = value["value"]
        elif value["configId"] == "toggle" and value["type"] == "boolean":
            enabled = value["value"]
    if profile.startswith("fork-"):
        state_file = Path(request["params"]["cwd"]) / "native-fork-state.json"
        if request["method"] == "session/fork":
            state_file.write_text(json.dumps({"source": request["params"]["sessionId"], "fork": session_id, "enabled": enabled}))
            if profile == "fork-save-failure":
                binding_dir = Path(request["params"]["cwd"]).parent / "acp"
                binding_dir.rename(binding_dir.with_name("acp-held"))
                binding_dir.write_text("Block binding persistence after native Fork creation")
        elif request["method"] == "session/resume" and state_file.exists():
            state = json.loads(state_file.read_text())
            if session_id == state["fork"]:
                enabled = state["enabled"]
    active_ids.add(session_id)
    result = {"configOptions": options(), "availableCommands": commands}
    if request["method"] in ["session/new", "session/fork"]:
        result["sessionId"] = session_id
    if replay:
        assert request["params"]["replayFrom"] == {"type": "start"}
        update(session_id, "user_message", messageId="native-user", content=[{"type": "text", "text": "Native question"}])
        update(session_id, "agent_message", messageId="native-answer", content=[{"type": "text", "text": "Native retained answer"}])
        update(session_id, "cursor_update", cursorId="source-cursor", anchor={"type": "agent_message", "messageId": "native-answer", "position": "after"}, capabilities={"fork": {}})
        update(session_id, "replay_complete")
        update(session_id, "state_update", state="idle", background=[])
    reply(request, result)
    if not replay:
        update(session_id, "state_update", state="idle", background=[])


profile = sys.argv[1] if len(sys.argv) > 1 else "supported"
session_cwd = None
selected = "exact-a"
thought = "low"
enabled = False
commands = [{"type": "command", "name": "review", "description": "Review", "input": {"type": "text", "hint": "files"}}]
next_id = 0
active_ids = set()
for line in sys.stdin:
    request = json.loads(line)
    method = request.get("method")
    params = request.get("params", {})
    if profile.startswith("fork-"):
        session_cwd = params.get("cwd", session_cwd)
        if session_cwd is not None:
            with (Path(session_cwd) / "native-fork-events.jsonl").open("a") as events:
                events.write(json.dumps({"method": method, "params": params}) + "\n")
    if method == "initialize":
        capabilities = {"session": {}}
        if profile in ["supported", "signed-out", "query-only", "selection", "fork-lifecycle", "fork-save-failure"]:
            capabilities["session"].update({key: {} for key in ["delete", "fork", "archive", "status", "options", "title"]})
            capabilities["providers"] = {}
            capabilities["auth"] = {"status": {}}
        if profile == "signed-out":
            capabilities["session"] = None
        reply(request, {"protocolVersion": 2, "capabilities": capabilities, "info": {"name": "native-fixture", "version": "1"}})
    elif method == "session/new":
        assert profile not in ["signed-out", "query-only"], "Read-only management must not create a native session"
        session_cwd = params["cwd"]
        next_id += 1
        setup(request, f"native-{next_id}")
    elif method == "session/resume":
        assert profile != "query-only", "Read-only management must not resume a native session"
        if session_cwd is None:
            session_cwd = params["cwd"]
        assert params["cwd"] == session_cwd
        setup(request, params["sessionId"], replay="replayFrom" in params)
    elif method == "session/list":
        if session_cwd is None:
            session_cwd = params["cwd"]
        assert params["cwd"] == session_cwd
        assert params.get("archived") in [None, "exclude", "include", "only"]
        if params.get("cursor") is None:
            reply(request, {"sessions": [{"sessionId": "source", "cwd": session_cwd, "additionalDirectories": ["/extra-a", "/extra-b"], "title": "Native title", "updatedAt": "2026-12-02T01:02:03.123456+08:00", "archived": params.get("archived") == "only"}], "nextCursor": ""})
        else:
            assert params["cursor"] == ""
            reply(request, {"sessions": [{"sessionId": "later", "cwd": session_cwd, "archived": False}]})
    elif method == "session/options":
        if session_cwd is None:
            session_cwd = params["cwd"]
        assert params["cwd"] == session_cwd
        reply(request, {"configOptions": options(), "availableCommands": commands})
    elif method == "session/set_config_option":
        if params["configId"] == "opaque-selector":
            assert params["type"] == "id"
            if profile == "selection":
                assert params["value"] in ["exact-a", "exact-b", "exact-c"]
                selected = params["value"]
                thought = "low"
                (Path(session_cwd) / "native-selection.json").write_text(json.dumps({"selected": selected, "thought": thought}))
            else:
                assert params["value"] == "exact-b"
                selected = "exact-b"
            enabled = True
        elif profile == "selection" and params["configId"] == "thought-selector":
            assert params["type"] == "id" and params["value"] == "high"
            thought = "high"
            (Path(session_cwd) / "native-selection.json").write_text(json.dumps({"selected": selected, "thought": thought}))
        else:
            assert params["configId"] == "toggle" and params["type"] == "boolean"
            enabled = params["value"]
        reply(request, {"configOptions": options()})
    elif method == "session/status" and params["sessionId"] not in active_ids and params["sessionId"] != "source":
        reply(request, {"status": "saved"})
    elif method == "session/status":
        reply(request, {"status": "open", "state": {"state": "idle", "stopReason": "cancelled", "usage": {"totalTokens": 18446744073709551615, "inputTokens": 2, "outputTokens": 3}, "background": [{"type": "tool_call", "toolCallId": "native-background"}]}})
    elif method == "session/set_title":
        reply(request, {"title": params["title"].strip()})
    elif method == "providers/list":
        reply(request, {"providers": [
            {"providerId": "main", "supported": ["anthropic", "openai"], "required": True, "current": {"apiType": "anthropic", "baseUrl": "https://example.invalid"}},
            {"providerId": "optional", "supported": ["openai"], "required": False, "current": None},
        ]})
    elif method == "providers/set":
        assert params["providerId"] == "main" and params["apiType"] == "openai"
        assert params["baseUrl"] == "https://configured.invalid"
        assert params["headers"] == {"X-Fixture": "explicit-input"}
        reply(request, {})
    elif method == "providers/disable":
        assert params["providerId"] == "optional"
        reply(request, {})
    elif method == "auth/status" and profile == "signed-out":
        reply(request, {"state": "unauthenticated", "accounts": []})
    elif method == "auth/status":
        reply(request, {"state": "authenticated", "accounts": [{"label": "Fixture account", "description": "Display only", "active": True, "name": "Fixture", "email": "fixture@example.invalid", "organization": "Example"}]})
    elif method == "session/fork":
        assert params["sessionId"] in ["source", "native-1"]
        if "cursorId" in params:
            assert params["cursorId"] == "source-cursor"
        next_id += 1
        setup(request, f"fork-{next_id}")
    elif method in ["session/archive", "session/unarchive"]:
        reply(request, {})
    elif method in ["session/close", "session/delete"]:
        active_ids.discard(params["sessionId"])
        if params["sessionId"] == "later":
            error(request, -32002)
        else:
            reply(request, {})
    elif method == "session/cancel":
        pass
    elif method == "session/prompt" and profile.startswith("fork-"):
        state = json.loads((Path(session_cwd) / "native-fork-state.json").read_text())
        assert params["sessionId"] == state["fork"], "Prompt must target the acknowledged fork, never the source"
        assert enabled is True, "Fork initial configuration must survive active use and resume"
        prompt = next(block["text"] for block in params["prompt"] if block["type"] == "text")
        reply(request, {"messageId": f"user-{prompt}"})
        update(params["sessionId"], "state_update", state="running", background=[])
        update(params["sessionId"], "agent_message", messageId=f"answer-{prompt}", content=[{"type": "text", "text": f"fork={state['fork']};input={prompt}"}])
        update(params["sessionId"], "state_update", state="idle", stopReason="end_turn", background=[])
    elif method == "session/prompt" and profile == "selection":
        prompt = next(block["text"] for block in params["prompt"] if block["type"] == "text")
        expected = {"native-baseline": "exact-a", "native-after-choice": "exact-b", "native-after-resume": "exact-b", "native-canonical-change": "exact-c"}[prompt]
        assert selected == expected, f"Native selection lost before {prompt}: {selected}"
        assert thought == "high", f"Unprotected reasoning was not configured before {prompt}: {thought}"
        reply(request, {"messageId": f"user-{prompt}"})
        update(params["sessionId"], "state_update", state="running", background=[])
        update(params["sessionId"], "agent_message", messageId=f"answer-{prompt}", content=[{"type": "text", "text": f"model={selected};thought={thought}"}])
        update(params["sessionId"], "state_update", state="idle", stopReason="end_turn", background=[])
    elif method == "session/prompt":
        raise AssertionError("Management must not submit a prompt")
    else:
        raise AssertionError(f"Unexpected management method: {method}")
