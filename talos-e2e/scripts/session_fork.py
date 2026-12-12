"""Branch through the real HTTP Gateway, Worker store, and model context."""

from concurrent.futures import ThreadPoolExecutor
from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer
import json
import os
from pathlib import Path
import socket
import subprocess
import tempfile
import threading
import time
import urllib.error
import urllib.request
from uuid import uuid4

import yaml

from model_protocol_fixture import MODEL, chat_chunks, prepare

ROOT = Path(__file__).resolve().parents[2]
PROVIDER = "chat-protocol-default"
PROMPTS = ("fork-probe-first", "fork-probe-second", "fork-probe-third", "fork-probe-child")


class ModelFixture(BaseHTTPRequestHandler):
    def do_POST(self):
        body = json.loads(self.rfile.read(int(self.headers["Content-Length"])))
        if body.get("stream"):
            users = [message["content"] for message in body["messages"] if message["role"] == "user"]
            latest = next(prompt for prompt in PROMPTS if prompt in json.dumps(users[-1]))
            request_context = json.dumps(body["messages"])
            self.server.model_inputs.append([prompt for prompt in PROMPTS if prompt in request_context])
            first, final = chat_chunks(latest, "off", True)
            text = first["choices"][0]["delta"]["content"]
            chunks = [
                {**first, "choices": [{"index": 0, "delta": {"content": text[:12]}, "finish_reason": None}]},
                {**first, "choices": [{"index": 0, "delta": {"content": text[12:]}, "finish_reason": None}]},
                final,
            ]
            payload = ("".join(f"data: {json.dumps(chunk)}\n\n" for chunk in chunks)
                       + "data: [DONE]\n\n").encode()
            content_type = "text/event-stream"
        else:
            content = "Fixture"
            user_input = body["messages"][-1].get("content")
            if isinstance(user_input, str) and user_input.startswith("{"):
                if "userMessage" in json.loads(user_input):
                    content = '{"operation":"noop"}'
            payload = json.dumps({"model": MODEL, "choices": [{
                "message": {"role": "assistant", "content": content},
                "finish_reason": "stop",
            }]}).encode()
            content_type = "application/json"
        self.send_response(200)
        self.send_header("Content-Type", content_type)
        self.send_header("Content-Length", str(len(payload)))
        self.end_headers()
        self.wfile.write(payload)

    def log_message(self, *_args):
        pass


class ApiFailure(AssertionError):
    def __init__(self, method, path, status, payload):
        self.code = json.loads(payload).get("error", {}).get("code")
        super().__init__(f"{method} {path}: {status} {payload}")


def request(origin, path, method="GET", body=None):
    headers = {"Content-Type": "application/json"} if body is not None else {}
    query = urllib.request.Request(origin + path, method=method, headers=headers,
                                   data=json.dumps(body).encode() if body is not None else None)
    try:
        with urllib.request.urlopen(query, timeout=20) as response:
            result = json.load(response)
    except urllib.error.HTTPError as error:
        raise ApiFailure(method, path, error.code, error.read().decode()) from error
    assert result["status"] == "success", result
    return result["data"]


def history(origin, session):
    return request(origin, f"/v1/sessions/{session}/history?limit=10")["data"]


def prompt_text(turn):
    assert turn["result"]["status"] == "completed", turn["result"]
    return next(block["content"]["data"]["text"]
                for message in turn["result"]["result"]["messages"] if message["role"] == "user"
                for block in message["blocks"] if block["content"]["type"] == "userContent")


def run_turn(origin, session, prompt):
    deadline = time.monotonic() + 20
    while True:
        try:
            turn = request(origin, "/v1/turns/start", "POST", {
                "sessionId": session,
                "input": {"content": [{"type": "text", "text": prompt}]},
            })["turnId"]
            break
        except ApiFailure as error:
            if error.code != "activeTurnRunning" or time.monotonic() >= deadline:
                raise
            time.sleep(0.1)
    while time.monotonic() < deadline:
        finished = next((item for item in history(origin, session)
                         if item["identity"]["turnId"] == turn), None)
        if finished is not None:
            assert prompt_text(finished) == prompt
            return turn
        time.sleep(0.1)
    raise AssertionError(f"Turn {turn} did not finish")


def exercise(origin, fixture):
    parent = str(uuid4())
    source_turns = [run_turn(origin, parent, prompt) for prompt in PROMPTS[:3]]
    route = f"/v1/sessions/{parent}/fork"
    body = {"sessionId": parent, "atTurnId": source_turns[1], "requestId": str(uuid4())}
    with ThreadPoolExecutor(max_workers=2) as executor:
        children = list(executor.map(lambda _: request(origin, route, "POST", body), range(2)))
    child = children[0]["id"]
    assert child != parent and children[1]["id"] == child
    assert len(fixture.model_inputs) == len(source_turns)
    assert children[0]["usage"]["tokens"]["total_tokens"] == 0, children[0]
    inherited = history(origin, child)
    assert [prompt_text(turn) for turn in inherited] == list(PROMPTS[:2])
    assert [turn["identity"] for turn in inherited] == [
        {"sessionId": child, "turnId": turn} for turn in source_turns[:2]
    ]
    request(origin, f"/v1/sessions/{parent}", "DELETE")
    assert [prompt_text(turn) for turn in history(origin, child)] == list(PROMPTS[:2])
    assert request(origin, route, "POST", body)["id"] == child
    run_turn(origin, child, PROMPTS[3])
    assert [prompt_text(turn) for turn in history(origin, child)] == [*PROMPTS[:2], PROMPTS[3]]
    assert [*PROMPTS[:2], PROMPTS[3]] in fixture.model_inputs, fixture.model_inputs
    # The terminal history fact can arrive before the execution lease is released.
    deadline = time.monotonic() + 20
    while True:
        try:
            request(origin, f"/v1/sessions/{child}/rebuild-view", "POST")
            break
        except ApiFailure as error:
            if error.code != "activeTurnRunning" or time.monotonic() >= deadline:
                raise
            time.sleep(0.1)
    assert [prompt_text(turn) for turn in history(origin, child)] == [*PROMPTS[:2], PROMPTS[3]]
    print("CASE session_fork PASS inherited=2 source_retired=true child_continues=true "
          "retry_same_child=true child_view_rebuild_preserved=true")


def main():
    report = Path(os.environ["TALOS_SCENARIO_REPORT_DIR"])
    report.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="talos-session-fork-") as home_name, \
            ThreadingHTTPServer(("127.0.0.1", 0), ModelFixture) as fixture:
        fixture.model_inputs = []
        worker = threading.Thread(target=fixture.serve_forever, daemon=True)
        worker.start()
        home = Path(home_name)
        config = home / "talos.yaml"
        prepare(ROOT / "conf/talos-dev.yaml", config, fixture.server_port, home / "models.tsv")
        settings = yaml.safe_load(config.read_text())
        settings["worker"]["agent"]["kernel"]["plugins"]["sources"] = []
        with socket.socket() as listener:
            listener.bind(("127.0.0.1", 0))
            port = listener.getsockname()[1]
        settings["server"]["gateway"].update(host="127.0.0.1", port=port, auth=False)
        config.write_text(yaml.safe_dump(settings))
        origin = f"http://127.0.0.1:{port}"
        env = {**os.environ, "TALOS_HOME": str(home), "TALOS_CONFIG": str(config),
               "TALOS_RESOURCE_DIR": str(ROOT)}
        with (report / "server.log").open("w") as log:
            server = subprocess.Popen([os.environ["TALOS_E2E_SERVER_BIN"]], env=env, stdout=log, stderr=log)
            try:
                for _ in range(200):
                    try:
                        with urllib.request.urlopen(origin + "/health", timeout=1):
                            break
                    except OSError:
                        assert server.poll() is None, "Server exited; inspect server.log"
                        time.sleep(0.1)
                else:
                    raise AssertionError("Server startup timed out")
                exercise(origin, fixture)
            finally:
                if server.poll() is None:
                    server.terminate()
                    try:
                        server.wait(timeout=10)
                    except subprocess.TimeoutExpired:
                        server.kill()
                        server.wait()
                fixture.shutdown()
                worker.join()


if __name__ == "__main__":
    main()
