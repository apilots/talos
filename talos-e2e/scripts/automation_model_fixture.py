"""Secretless upstream for real Automation Tool/Service/Execution acceptance.

Only the model protocol is controlled. All business mutations and observations
use the real SDK; files coordinate model streaming with the test driver.
"""
from http.server import ThreadingHTTPServer
from pathlib import Path
import json
import re
import signal
import sys
import threading
import time

from e2e_net import JsonFixtureHandler

_MOCK_PY = Path(__file__).resolve().parents[2] / "talos-rs/crates/common/llm/mock/python"
if str(_MOCK_PY) not in sys.path:
    sys.path.insert(0, str(_MOCK_PY))
from mockllm import MockLlmServer

MODEL = "automation-controlled"
PROVIDER = "automation-fixture"
KEY = "loopback-fixture-key"
MARKER = re.compile(r"AUTO_CASE=([a-z]+_[a-f0-9]+)")


def prepare(template, destination, port):
    import yaml
    config = yaml.safe_load(Path(template).read_text())
    config["llm"]["provider"] = PROVIDER
    config["llm"]["model"] = MODEL
    config["llm"]["custom_providers"] = {PROVIDER: {
        "name": "Controlled automation", "protocol": "chat", "api_key": KEY,
        "base_url": f"http://127.0.0.1:{port}/v1",
        "http_timeouts": {"connect_secs": 3, "response_secs": 180,
                          "stream_idle_secs": 30, "stream_total_secs": 180},
        "models": [{"id": MODEL, "name": MODEL, "context_window": 131072,
                    "reasoning": False, "input": ["text"], "cost": {}}],
    }}
    config["agent"]["inner_model"] = {"provider": PROVIDER, "id": MODEL}
    config["agent"]["kernel"]["tools"]["enable_mcp_tools"] = False
    config["gateway"]["auth"] = False
    auth_port_file = Path(destination).parent / "auth-port"
    auth_port = int(auth_port_file.read_text()) if auth_port_file.exists() else port
    config.setdefault("cloud", {})["api_base_url"] = f"http://127.0.0.1:{auth_port}"
    config["connections"] = {"base_url": "https://127.0.0.1:9", "trusted_ca_file": None, "registration": None}
    config["automation"]["dream_memory_maintenance"]["cron"] = "0 0 0 1 1 *"
    Path(destination).write_text(yaml.safe_dump(config, sort_keys=False))
    Path(destination).with_suffix(".json").write_text(json.dumps(config))


def assert_selection(contents, mode, prompt):
    assert any(item == {'type': 'text', 'text': prompt} for item in contents), contents
    selected = [item for item in contents if item['type'] == 'skillSelection']
    assert len(selected) == 1 and selected[0]['name'] == mode, contents
    assert '/.system/' + mode + '/' in selected[0]['path'], selected


def nested(value):
    yield value
    if isinstance(value, dict):
        for item in value.values():
            yield from nested(item)
    elif isinstance(value, list):
        for item in value:
            yield from nested(item)
    elif isinstance(value, str) and value.lstrip().startswith(("{", "[")):
        try:
            yield from nested(json.loads(value))
        except json.JSONDecodeError:
            pass


def snapshot(messages):
    for message in reversed(messages):
        if message.get("role") == "tool":
            for value in nested(message.get("content")):
                if isinstance(value, dict) and "sessionId" in value and "loops" in value and "goal" in value:
                    return value
    raise AssertionError("real Tool result did not contain its Session snapshot")


def serve(directory, address=("127.0.0.1", 0), model=MODEL, key=KEY):
    directory.mkdir(parents=True, exist_ok=True)
    lock = threading.Lock()

    def record(name, value):
        with lock:
            with (directory / name).open("a") as output:
                output.write(json.dumps(value) + "\n")

    class AuthHandler(JsonFixtureHandler):
        def do_POST(self):
            body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
            if self.path != "/v1/auth/introspect":
                self.send_json(404, {"error": "not_found"})
                return
            self.send_json(200, {"active": body.get("token") == "user-1",
                "user": {"user_id": "user-1", "email": "fixture@example.invalid", "username": "fixture",
                         "role": "user", "type": "free", "status": "active"},
                "capabilities": {"is_admin": False, "role": "user", "scopes": ["sessions:read", "sessions:write"]},
                "entitlement": {"can_use": True, "plan": "free", "reason": None}, "expires_at_ms": None})

    def gate(marker, name):
        (directory / f"{marker}.{name}").touch()
        until = time.monotonic() + 150
        while not (directory / f"{marker}.release-{name}").exists():
            assert time.monotonic() < until, f"driver did not release {marker}.{name}"
            time.sleep(0.05)

    def action_reply(call, action):
        return {"tool": {"id": call, "name": "automation", "arguments": action}}

    def handle_model(request):
        body = request["body"]
        try:
            assert request["path"] == "/v1/chat/completions", request["path"]
            assert request["headers"].get("authorization") == f"Bearer {key}"
            assert body["model"] == model
            if not body.get("stream"):
                return {"text": '{"operation":"noop"}'}
            messages = body["messages"]
            matches = MARKER.findall(json.dumps(messages))
            assert matches, "Agent automation marker missing"
            marker = matches[-1]
            kind = marker.split("_", 1)[0]
            triggers = [index for index, message in enumerate(messages)
                        if message.get("role") == "user" and marker in json.dumps(message.get("content"))]
            registration = "controlled automation work" in json.dumps(messages[triggers[-1]].get("content"))
            iteration_path = directory / f"{marker}.iteration"
            iteration = 0 if registration else int(iteration_path.read_text()) if iteration_path.exists() else 1
            current = messages[triggers[-1]:]
            calls = {message.get("tool_call_id"): message for message in current if message.get("role") == "tool"}
            assert any(tool.get("function", {}).get("name") == "automation" for tool in body.get("tools", []))
            record("requests.jsonl", {"marker": marker, "iteration": iteration, "body": body})
            if kind == "pending":
                gate(marker, "busy")
                return {"text": "Ordinary User Turn finished"}
            if iteration == 0:
                instruction = "check progress every 10081 minutes" if kind == "fixedlong" else (
                    "check progress; model decides the next check time" if kind in {"dynamic", "dynamicstop"} else "check progress every 1 minute")
                if kind not in {"goal", "goalcarry"}:
                    assert instruction in json.dumps(messages[triggers[-1]]), "controlled input must state the requested cadence"
                call = f"create-{marker}"
                if call in calls:
                    snapshot(messages)
                    if kind == "stop":
                        gate(marker, "registered")
                    return {"text": "Registration acknowledged; automatic work uses the Session queue"}
                action = {"type": "create", "objective": f"AUTO_CASE={marker} controlled Goal work", "tokenBudget": None} if kind in {"goal", "goalcarry"} else {
                    "type": "create", "prompt": f"AUTO_CASE={marker} controlled Loop work; {instruction}",
                    "schedule": {"type": "modelDecided"} if kind in {"dynamic", "dynamicstop"} else {"type": "fixedInterval", "minutes": 10081 if kind == "fixedlong" else 1}}
                return action_reply(call, {"target": "goal" if kind in {"goal", "goalcarry"} else "loop", "action": action})
            if kind == "goalcarry" and iteration == 1:
                call = f"progress-{marker}"
                if call in calls:
                    (directory / f"{marker}.iteration").write_text("2")
                    return {"text": "Inspected the controlled work artifact; continue the same Goal next Turn"}
                gate(marker, "work-1")
                return {"tool": {"id": call, "name": "Read", "arguments": {"path": str(directory / "port")}}}
            if kind in {"goal", "goalcarry"}:
                read, call = f"read-{marker}-{iteration}", f"complete-{marker}"
                if call in calls:
                    return {"text": "Goal completion declared; settle this Turn normally"}
                if read not in calls:
                    return action_reply(read, {"target": "goal", "action": {"type": "read"}})
                gate(marker, f"work-{iteration}")
                goal = snapshot(messages)["goal"]
                return action_reply(call, {"target": "goal", "action": {"type": "complete", "goalId": goal["id"],
                    "objectiveRevision": goal["objectiveRevision"], "evidence": "Controlled Goal work finished"}})
            if kind in {"fixed", "fixedlong"}:
                gate(marker, f"work-{iteration}")
                return {"text": f"Fixed Loop work {iteration} finished"}
            if kind == "dynamicstop":
                read, stop = f"read-{marker}-{iteration}", f"stop-{marker}"
                if read not in calls:
                    return action_reply(read, {"target": "loop", "action": {"type": "list"}})
                if stop in calls:
                    gate(marker, "declared")
                    return {"text": "Model Stop declaration settles with the current Loop Turn"}
                gate(marker, f"work-{iteration}")
                task = snapshot(messages)["loops"][0]
                return action_reply(stop, {"target": "loop", "action": {"type": "decide", "loopId": task["id"],
                    "configRevision": task["configRevision"], "decision": {"type": "stop", "reason": "Controlled task is complete; stop checking"}}})
            if kind == "dynamic":
                read, valid = f"read-{marker}-{iteration}", f"continue-{marker}"
                if read not in calls:
                    return action_reply(read, {"target": "loop", "action": {"type": "list"}})
                if valid in calls:
                    gate(marker, "declared")
                    return {"text": "Old revision decision awaits normal settlement"}
                task = snapshot(messages)["loops"][0]
                gate(marker, f"work-{iteration}")
                return action_reply(valid, {"target": "loop", "action": {
                    "type": "decide", "loopId": task["id"], "configRevision": task["configRevision"],
                    "decision": {"type": "continue", "delayMinutes": 1, "reason": "Controlled model next check"}}})
            raise AssertionError(f"stopped Loop unexpectedly executed: {marker}")
        except Exception as error:
            record("errors.jsonl", {"error": repr(error), "body": body})
            raise

    stop = threading.Event()
    for sig in (signal.SIGTERM, signal.SIGINT):
        signal.signal(sig, lambda *_args: stop.set())
    auth_server = ThreadingHTTPServer(("127.0.0.1", 0), AuthHandler)
    auth_thread = threading.Thread(target=auth_server.serve_forever, daemon=True)
    auth_thread.start()
    try:
        (directory / "auth-port").write_text(str(auth_server.server_port))
        requested_port = address[1] or None
        with MockLlmServer(handle_model, port=requested_port) as server:
            (directory / "port").write_text(str(server.port))
            stop.wait()
    finally:
        auth_server.shutdown()
        auth_server.server_close()
        auth_thread.join(timeout=5)


if __name__ == "__main__":
    if sys.argv[1] == "serve":
        serve(Path(sys.argv[2]))
    elif sys.argv[1] == "prepare":
        prepare(sys.argv[2], sys.argv[3], int(sys.argv[4]))
