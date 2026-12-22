"""Secretless Talo acceptance against a disposable Server, registry and Worker."""
import argparse
from contextlib import ExitStack
from concurrent.futures import ThreadPoolExecutor
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import urllib.request
import uuid

import yaml

sys.path.insert(0, str(Path(__file__).resolve().parents[1]))
from e2e_net import create_test_server_certificate
from fixture import (
    ACCOUNTS, MODEL_PROVIDER, REPORT, ROOT, TERMINAL_EVENTS, TOKEN, agent_frames, config,
    configure, data, free_port, http, http_response, start_ingress, wait,
)
from lifecycle import container_args
from media import media
from managed_talo_access import configure_accounts, exercise_access

configure_accounts()

SERVER_IMAGE = os.environ.get("TALOS_E2E_SERVER_IMAGE", "talos-server:browser-e2e")
WORKER_IMAGE = os.environ.get("TALOS_E2E_WORKER_IMAGE", "talos-worker:browser-e2e")
RECOVERY = os.environ.get("TALOS_E2E_TALO_RECOVERY") == "1"
SOCKET = os.environ.get("TALOS_E2E_DOCKER_SOCKET", "/var/run/docker.sock")
REGISTRY_IMAGE = "registry:2@sha256:a3d8aaa63ed8681a604f1dea0aa03f100d5895b6a58ace528858a7b332415373"
ASSISTANT = "/v1/computers/managed-worker"
LABEL = "io.talos.managed-worker.instance"
AUTOMATION_MARKERS = {"goal": "goal_aa", "loop": "dynamicstop_bb"}


def native_automation_prompt(stage):
    prompt = f"AUTO_CASE={AUTOMATION_MARKERS[stage]} controlled automation work"
    if stage == "loop":
        prompt += "; check progress; model decides the next check time"
    return prompt


FIXTURE_PROGRAM = r"""
from http.server import ThreadingHTTPServer
from threading import Event, Thread
import os, select, socket, socketserver, subprocess
import json
from fixture import Fixture, USER, auxiliary_response, wait
from managed_talo_access import configure_accounts

configure_accounts()

if os.environ.get("TALOS_E2E_ADMIN_ACCOUNT") == "1":
    USER["role"] = "admin"

blocked = Event()
failed_once = Event()

class RegistrationRelay(socketserver.BaseRequestHandler):
    def handle(self):
        if blocked.is_set():
            return
        with socket.create_connection(("127.0.0.1", 9443)) as upstream:
            streams = {self.request: upstream, upstream: self.request}
            while not blocked.is_set():
                for source in select.select(list(streams), [], [], .2)[0]:
                    payload = source.recv(65536)
                    if not payload:
                        return
                    streams[source].sendall(payload)

class ManagedFixture(Fixture):
    def do_GET(self):
        if os.environ.get("TALOS_E2E_TALO_RECOVERY") == "1" and self.path in ("/fault/drop", "/fault/restore"):
            (blocked.set if self.path.endswith("/drop") else blocked.clear)()
            return self.reply({"blocked": blocked.is_set()})
        return super().do_GET()

    def chat_completion(self, request):
        if request.get("stream"):
            if not failed_once.is_set() and "TALO_FAIL_ONCE" in json.dumps(request["messages"]):
                failed_once.set()
                return self.reply({"error": {"message": "Deliberate failed attempt", "type": "invalid_request_error"}}, 400)
            return self.stream_completion("talo-fixture", self.chat_parts(request), created=1, flush=False)
        try:
            answer = auxiliary_response(request)
        except (ValueError, KeyError, TypeError):
            answer = "TALO_WAKE_OK"
        self.reply_completion("talo-fixture", {"role": "assistant", "content": answer}, created=1)

    def chat_parts(self, request):
        if "native chat verification" not in json.dumps(request["messages"]):
            yield {"role": "assistant", "content": "TALO_WAKE_OK"}
            return
        yield {"role": "assistant", "content": "TALO_CHAT"}
        self.wfile.flush()
        wait(lambda: os.path.exists("/fixture/native-chat-visible"), "Electron rendered the first chunk", seconds=40)
        yield {"role": "assistant", "content": "_OK\n\n[Worker report](talo-preview.txt)"}

if os.environ.get("TALOS_E2E_NATIVE_AUTOMATION") == "1":
    from pathlib import Path
    from automation_model_fixture import serve
    Thread(target=serve, args=(Path("/tmp/talo-e2e/automation"), ("0.0.0.0", 18081),
                               "browser-fixture", "fixture"), daemon=True).start()
server = ThreadingHTTPServer(("0.0.0.0", 18080), ManagedFixture)
Thread(target=server.serve_forever, daemon=True).start()
if os.environ.get("TALOS_E2E_TALO_RECOVERY") == "1":
    relay = socketserver.ThreadingTCPServer(("0.0.0.0", 9444), RegistrationRelay)
    Thread(target=relay.serve_forever, daemon=True).start()
if os.environ.get("TALOS_E2E_FIXTURE_SIDECAR") == "1":
    Event().wait()
else:
    raise SystemExit(subprocess.call(["/opt/talos/bin/talos-server"]))
"""


def docker(*args, check=True):
    result = subprocess.run(["docker", *args], text=True, stdout=subprocess.PIPE,
                            stderr=subprocess.STDOUT if args[0] == "logs" else subprocess.PIPE, timeout=300)
    if check and result.returncode:
        raise RuntimeError(f"docker {args[0]} failed: {result.stderr.strip()}")
    return result.stdout.strip()


def server_files(files, gateway, rpc_port, model_port, worker_image):
    cert, key = files / "server.crt", files / "server.key"
    create_test_server_certificate(cert, key, gateway, f"IP:{gateway},IP:127.0.0.1")
    key.chmod(0o644)  # Disposable fixture key, mounted read-only for the image's UID.
    profile = configure(yaml.safe_load((ROOT / "conf/talos-dev.yaml").read_text()), files, 8080, 18080)
    profile["gateway"]["host"] = "0.0.0.0"
    profile["agent_node"] = {"control_plane": {
        "bind_address": "0.0.0.0:9443",
        "tls_certificate_file": "/fixture/server.crt",
        "tls_private_key_file": "/fixture/server.key",
    }}
    profile["cloud"].update(agent_base_url="https://127.0.0.1:9443", agent_trusted_ca_file="/fixture/server.crt")
    profile["talos"] = {
        "worker": {"runtime": {
            "kind": "DockerEngine",
            "image": worker_image,
            "control_plane_endpoint": f"https://{gateway}:{rpc_port}",
            "trusted_ca_file": "/fixture/server.crt",
        }},
        "server": {"runtime": {"idle_timeout_seconds": 12}},
    }
    (files / "talos.yaml").write_text(yaml.safe_dump(profile, sort_keys=False))
    profile["llm"]["custom_providers"][MODEL_PROVIDER]["base_url"] = f"http://{gateway}:{model_port}/v1"
    return profile["llm"]


def managed_resource(kind, instance):
    args = ("ps", "-a") if kind == "container" else (kind, "ls")
    return docker(*args, "--filter", f"label={LABEL}={instance}", "--format", "{{.ID}}" if kind == "container" else "{{.Name}}").splitlines()


class DockerObservations:
    disk_quota = "unsupported"
    start_reuses_compute = True

    def compute(self, instance):
        [container] = managed_resource("container", instance)
        return container

    def identity(self, container):
        return docker("inspect", "--format", "{{.Id}}", container)

    def replacement(self, instance, previous_id):
        containers = managed_resource("container", instance)
        return next((container for container in containers if self.identity(container) != previous_id), None)

    def home(self, instance):
        [volume] = managed_resource("volume", instance)
        return volume

    def stopped(self, instance, container):
        return docker("inspect", "--format", "{{.State.Status}}", container) == "exited"

    def running(self, instance):
        return docker("inspect", "--format", "{{.State.Running}}", self.compute(instance)) == "true"

    def execute(self, container, *command):
        return docker("exec", container, *command)

    def assert_removed(self, instance):
        assert not any(managed_resource(kind, instance) for kind in ("container", "volume"))


def phase(base, expected):
    snapshot = data(http(base + ASSISTANT))["instance"]
    if snapshot and snapshot["phase"] == "failed":
        raise AssertionError(f"Talo failed during {expected}: {snapshot['error']}")
    return snapshot if snapshot and snapshot["phase"] == expected else None


def exercise(base, instances, worker_model, faults, observed, before_delete=None, native_stage=None):
    for token, user in ACCOUNTS.items():
        current = data(http(base + "/v1/user", token=token))["user"]
        assert (current["user_id"], current["role"], current["type"]) == (
            user["user_id"], user["role"], user["type"],
        ), current
    bob = next(token for token in ACCOUNTS if token != TOKEN)
    exercise_access(base)
    assert data(http(base + ASSISTANT)) == {"enabled": True, "instance": None}
    assert http(base + ASSISTANT, {}, token="no-such-fixture-user")["status"] != "success"
    if native_stage:
        try:
            native_stage("initialize")
        finally:
            instance = data(http(base + ASSISTANT))["instance"]
            if instance:
                instances.append(instance["instanceId"])
    created = data(http(base + ASSISTANT, {}))["instance"]
    instance = created["instanceId"]
    if instance not in instances:
        instances.append(instance)
    assert data(http(base + ASSISTANT, {}))["instance"]["instanceId"] == instance
    node = created["nodeId"]
    assert data(http(base + ASSISTANT, token=bob))["instance"] is None

    def action(kind, observed, token=TOKEN, **fields):
        return http(base + f"{ASSISTANT}/{instance}/{kind}", {
            "expectedGeneration": observed["generation"],
            **fields,
        }, token=token)

    ready = wait(lambda: phase(base, "ready"), "authenticated TLS registration", seconds=130)
    assert ready["nodeId"] == node and ready["diskQuota"] == observed.disk_quota, ready
    assert data(http(base + f"/v1/computers/{node}"))["available"]
    assert http(base + f"/v1/computers/{node}", token=bob)["status"] != "success"
    assert action("stop", ready, token=bob)["status"] != "success"
    assert action("delete", ready, confirmDataLoss=False)["status"] != "success"
    print("PASS create -> Worker-initiated TLS gRPC registration -> Ready; instance is account-scoped", flush=True)

    worker = observed.compute(instance)
    volume = observed.home(instance)
    first_id = observed.identity(worker)
    observed.execute(worker, "/bin/bash", "-ec", 'umask 077; printf t > "$TALOS_HOME/e2e-retain"')
    # Reproduce a retained v0.1.18 Home before the existing stop/start check.
    credential_hash = observed.execute(worker, "python3", "-c", r"""
from pathlib import Path
import hashlib, os
home = Path(os.environ['TALOS_HOME'])
config = home / 'conf/talos.yaml'
source = config.read_text()
assert source.count('    transport: direct\n') == 1
config.write_text(source.replace('    transport: direct\n', '    transport: null\n'))
print(hashlib.sha256((home / 'conf/node.credential').read_bytes()).hexdigest())
""")
    data(action("stop", ready))
    stopped = wait(lambda: phase(base, "stopped"), "manual stop")
    assert observed.stopped(instance, worker)
    assert action("start", ready)["status"] != "success"  # stale generation
    data(action("start", stopped))
    ready = wait(lambda: phase(base, "ready"), "same Worker start and registration")
    started_id = observed.identity(observed.compute(instance))
    assert (started_id == first_id) == observed.start_reuses_compute
    upgraded_hash = observed.execute(observed.compute(instance), "python3", "-c", r"""
from pathlib import Path
import hashlib, os
home = Path(os.environ['TALOS_HOME'])
assert '    transport: direct\n' in (home / 'conf/talos.yaml').read_text()
print(hashlib.sha256((home / 'conf/node.credential').read_bytes()).hexdigest())
""")
    assert upgraded_hash == credential_hash
    assert ready['nodeId'] == node
    print("PASS retained v0.1.18 transport:null upgrades to packaged direct with the same identity", flush=True)
    data(action("reset", ready))
    ready = wait(lambda: phase(base, "ready"), "replacement Worker registration")
    replacement = observed.compute(instance)
    replacement_id = observed.identity(replacement)
    assert replacement_id != started_id
    assert ready["nodeId"] == node and ready["instanceId"] == instance
    assert ready["conversationSessionId"] == created["conversationSessionId"]
    assert observed.home(instance) == volume
    assert observed.execute(replacement, "/bin/bash", "-ec", 'cat "$TALOS_HOME/e2e-retain"') == "t"
    print("PASS manual stop, stale generation rejection, Worker Start and Home-preserving Reset", flush=True)

    sleeping = wait(lambda: phase(base, "sleeping"), "idle sleep", seconds=45)
    assert observed.stopped(instance, replacement)
    directory = base + f"/v1/fs/directory?nodeId={node}"
    assert http(directory)["status"] != "success"
    assert phase(base, "sleeping")["generation"] == sleeping["generation"]
    assert data(http(directory + "&wakeIfSleeping=true"))["directory"]["readable"]
    ready = wait(lambda: phase(base, "ready"), "Worker registration after explicit directory access")
    assert ready["generation"] > sleeping["generation"] and ready["nodeId"] == node
    awake = observed.compute(instance)
    assert (observed.identity(awake) == replacement_id) == observed.start_reuses_compute
    assert observed.home(instance) == volume
    print("PASS idle sleep; passive read leaves it stopped and explicit access wakes the same Computer", flush=True)

    headers = {"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"}
    request = urllib.request.Request(base + f"/v1/llm?nodeId={node}",
                                     data=json.dumps(worker_model).encode(), headers=headers, method="PUT")
    with urllib.request.urlopen(request, timeout=30) as response:
        data(json.load(response))
    wait(lambda: phase(base, "sleeping"), "idle sleep before first Turn", seconds=45)
    session = ready["conversationSessionId"]
    assert http(base + f"/v1/sessions/{session}")["error"]["code"] == "resourceNotFound"
    start_payload = {
        "sessionId": session,
        "modelSelection": {"modelRef": {"provider": MODEL_PROVIDER, "id": "browser-fixture"}, "reasoningEffort": None},
        "input": {"content": [
            {"type": "skillSelection", "name": "goal", "path": ""},
            {"type": "text", "text": "pause the deployment until the tests pass"},
        ]},
    }

    start_url = base + "/v1/turns/start"
    assert http(start_url, start_payload, token=bob)["error"]["code"] == "resourceNotFound"
    assert http(start_url, {**start_payload, "nodeId": "embedded"})["error"]["code"] == "invalidRequest"
    assert http(start_url, {**start_payload, "projectId": "other-project"})["error"]["code"] == "invalidRequest"
    assert phase(base, "sleeping")

    def start_first_turn():
        request = urllib.request.Request(base + "/v1/turns/start", data=json.dumps(start_payload).encode(),
            headers={**headers, "Idempotency-Key": "managed-talo-first-turn"})
        with urllib.request.urlopen(request, timeout=65) as response:
            return data(json.load(response))

    turn = start_first_turn()
    events = urllib.request.Request(base + f"/v1/sessions/{session}/events?limit=1000&turn_id={turn['turnId']}",
                                    headers=headers)
    answer = False
    resolved_goal = False
    with urllib.request.urlopen(events, timeout=45) as response:
        for record, line in agent_frames(response):
            event = record["payload"]
            if event["type"] == "messageBlockStarted":
                content = event["data"]["block"]["content"]
                if content["type"] == "userContent":
                    selection = content["data"]
                    resolved_goal = resolved_goal or (
                        selection["type"] == "skillSelection" and selection["name"] == "goal" and bool(selection["path"])
                    )
            answer = answer or b"TALO_WAKE_OK" in line
            if event["type"] in TERMINAL_EVENTS:
                assert event["type"] == "turnCompleted" and answer and resolved_goal, event
                break
        else:
            raise AssertionError("Talo Turn did not publish a terminal event")
    ready = wait(lambda: phase(base, "ready"), "ready after first Turn")
    saved = data(http(base + f"/v1/sessions/{session}"))["session"]
    assert saved["sessionKind"] == "talo", saved
    assert saved["id"] == session and saved["nodeId"] == node and saved["projectId"] is None
    print("PASS first Turn materializes the bound non-Project Talo Session and resolves the Goal Skill after Wake", flush=True)

    if native_stage:
        workspace = data(http(base + f"/v1/workspace/info?nodeId={node}"))["userWorkspaceDir"]
        observed.execute(awake, "sh", "-ec", 'mkdir -p "$1"; echo "Report from the Talo Worker" > "$1/talo-preview.txt"', "sh", workspace)
        native_stage("chat")
        native_stage("automation")
    exercise_access(base, ready, session)
    media(base, node, observed.compute(instance), http, data, wait, REPORT, observed.execute)
    if RECOVERY:
        recovery(base, faults, instance, node, ready, action, worker_model, session, start_first_turn, turn, observed)
    if before_delete:
        before_delete()
        data(http(base + "/v1/user"))
        restarted = data(http(base + ASSISTANT))["instance"]
        assert restarted["instanceId"] == instance and restarted["nodeId"] == node
        if restarted["phase"] == "sleeping":
            data(http(directory + "&wakeIfSleeping=true"))
        wait(lambda: phase(base, "ready"), "ready after Server restart")
        assert observed.home(instance) == volume
        print("PASS Server restart preserves the managed instance, Computer and Home", flush=True)

    current = data(http(base + ASSISTANT))["instance"]
    data(action("delete", current, confirmDataLoss=True))
    wait(lambda: data(http(base + ASSISTANT))["instance"] is None, "Talo deletion")
    observed.assert_removed(instance)
    assert http(base + f"/v1/computers/{node}")["status"] != "success"
    print("PASS confirmed Delete removed runtime resources, Home and Computer registration", flush=True)


def recovery(base, faults, instance, node, ready, action, worker_model, session, start_first_turn, first_turn, observed):
    evidence = []
    worker = observed.compute(instance)
    worker_id = observed.identity(worker)
    volume = observed.home(instance)
    check_node = lambda: data(http(base + f"/v1/computers/{node}"))
    if probe := os.environ.get("TALOS_E2E_TALO_DESKTOP_PROBE"):
        subprocess.run([probe, base, node, str(REPORT), "before-reset"], check=True, timeout=100)
        ready = wait(lambda: phase(base, "ready"), "ready after native desktop")
    http(faults + "/fault/drop")
    offline = wait(lambda: phase(base, "offline"), "Worker disconnect")
    assert offline["generation"] == ready["generation"] and not check_node()["available"]
    assert observed.identity(observed.compute(instance)) == worker_id
    http(faults + "/fault/restore")
    ready = wait(lambda: phase(base, "ready"), "Worker reconnect", seconds=45)
    assert ready["generation"] == offline["generation"] and ready["nodeId"] == node
    evidence.append({"case": "worker-reconnect", "generation": ready["generation"], "sameCompute": True})
    print("PASS Worker drops offline and reconnects without replacing its compute or generation", flush=True)

    sleeping = wait(lambda: phase(base, "sleeping"), "idle sleep before queued Turn", seconds=65)
    assert start_first_turn() == first_turn
    assert phase(base, "ready")["generation"] == sleeping["generation"] + 1
    assert len(data(http(base + f"/v1/sessions/{session}/history"))["data"]) == 1
    sleeping = wait(lambda: phase(base, "sleeping"), "idle after replay", seconds=65)
    invalid_start = http(base + "/v1/turns/start", {
        "sessionId": session, "nodeId": node, "projectId": "wrong-project",
        "input": {"content": [{"type": "text", "text": "Invalid binding must not wake Talo"}]},
    })
    assert invalid_start.get("error", {}).get("code") == "invalidRequest", invalid_start
    retry_payload = {
        "sessionId": session, "clientMessageId": "invalid-retry",
        "input": {"content": [{"type": "text", "text": "Invalid retry must not create a Turn"}]},
    }
    malformed = http(base + "/v1/turns/retry", {**retry_payload, "retryOfMessageId": ""})
    assert malformed.get("error", {}).get("code") == "invalidRequest", malformed
    assert phase(base, "sleeping")["generation"] == sleeping["generation"]
    evidence.append({"case": "turn-command-validation", "replayedOriginalTurn": True, "invalidBindingsStayedAsleep": True})
    print("PASS accepted Turn replay wakes once and malformed commands leave Talo asleep", flush=True)

    # Missing and successful messages cannot authorize a cold start.
    retry = http(base + "/v1/turns/retry", {**retry_payload, "retryOfMessageId": "missing-message"})
    assert retry.get("error", {}).get("code") == "retrySourceMismatch", retry
    assert phase(base, "sleeping")["generation"] == sleeping["generation"]
    completed = http(base + "/v1/turns/retry", {**retry_payload, "retryOfMessageId": first_turn["messageId"]})
    assert completed["error"]["code"] == "retrySourceMismatch", completed
    assert phase(base, "sleeping")["generation"] == sleeping["generation"]
    for path in ("?passive=true", "/history?passive=true", "/subagents"):
        snapshot = http(base + f"/v1/sessions/{session}" + path)
        assert snapshot.get("error", {}).get("code") == "serviceUnavailable", snapshot
    for path in ("message-queue/list", "automation/read"):
        snapshot = http(base + f"/v1/{path}", {"sessionId": session})
        assert snapshot.get("error", {}).get("code") == "serviceUnavailable", snapshot
    assert phase(base, "sleeping")["generation"] == sleeping["generation"]
    with ThreadPoolExecutor(max_workers=4) as clients:
        details = list(clients.map(lambda _: data(http(base + f"/v1/sessions/{session}"))["session"], range(4)))
    assert all(item["id"] == session and item["nodeId"] == node for item in details)
    assert phase(base, "ready")["generation"] == sleeping["generation"] + 1
    evidence.append({"case": "concurrent-detail-wake", "requests": 4, "wakes": 1})
    history = base + f"/v1/sessions/{session}/history"
    original = data(http(history))["data"]
    assert len(original) == 1
    sleeping = wait(lambda: phase(base, "sleeping"), "idle sleep after concurrent detail access", seconds=65)
    assert data(http(history))["data"] == original
    assert phase(base, "ready")["generation"] == sleeping["generation"] + 1
    sleeping = wait(lambda: phase(base, "sleeping"), "idle sleep after history access", seconds=65)
    http(faults + "/fault/drop")
    add_payload = {
        "sessionId": session,
        "input": {"content": [{"type": "text", "text": "Talo queued Turn after delayed registration"}]},
    }

    def add_message():
        request = urllib.request.Request(base + "/v1/message-queue/add", data=json.dumps(add_payload).encode(),
            headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"})
        with urllib.request.urlopen(request, timeout=120) as response:
            return data(json.load(response))

    with ThreadPoolExecutor(max_workers=1) as executor:
        pending = executor.submit(add_message)
        try:
            wait(lambda: phase(base, "waitingForRegistration"), "queued Turn starts Wake")
            time.sleep(5)
            assert not pending.done(), "Add succeeded before Worker acknowledgement"
            assert http(history + "?passive=true").get("error", {}).get("code") == "serviceUnavailable"
        finally:
            http(faults + "/fault/restore")
        pending.result(timeout=60)

    def queued_turn_completed():
        turns = data(http(history))["data"]
        return turns if len(turns) == 2 and all(turn["result"]["status"] == "completed" for turn in turns) else None

    turns = wait(queued_turn_completed, "queued Turn dispatches after delayed registration", seconds=45)
    assert turns[:1] == original
    assert not data(http(base + "/v1/message-queue/list", {"sessionId": session}))["messages"]
    evidence.append({"case": "queued-wake", "workerAcknowledged": True, "completedTurns": 1})
    print("PASS queued User Turn waits for Worker acknowledgement and dispatches once after registration", flush=True)

    sleeping = wait(lambda: phase(base, "sleeping"), "idle sleep before Wake timeout", seconds=65)
    http(faults + "/fault/drop")
    missed_session = f"sess_talo_timeout_{uuid.uuid4().hex}"
    request = urllib.request.Request(base + "/v1/turns/start", data=json.dumps({
        "sessionId": missed_session, "nodeId": node,
        "input": {"content": [{"type": "text", "text": "This must not be dispatched"}]},
    }).encode(), headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"})

    def add_without_registration():
        request = urllib.request.Request(base + "/v1/message-queue/add", data=json.dumps({
            "sessionId": session,
            "input": {"content": [{"type": "text", "text": "This queued message must not be dispatched"}]},
        }).encode(), headers={"Authorization": f"Bearer {TOKEN}", "Content-Type": "application/json"})
        started = time.monotonic()
        try:
            urllib.request.urlopen(request, timeout=120).close()
            raise AssertionError("Queue Add succeeded without a registered Worker")
        except urllib.error.HTTPError as error:
            assert error.code == 504 and json.load(error)["error"]["code"] == "timeout"
        return time.monotonic() - started

    executor = ThreadPoolExecutor(max_workers=1)
    pending_add = executor.submit(add_without_registration)
    started = time.monotonic()
    try:
        urllib.request.urlopen(request, timeout=120).close()
        raise AssertionError("Wake admitted a Turn without a registered Worker")
    except urllib.error.HTTPError as error:
        assert error.code == 504 and json.load(error)["error"]["code"] == "timeout", error
    elapsed = round(time.monotonic() - started, 2)
    assert 44 <= elapsed < 65
    add_elapsed = pending_add.result(timeout=120)
    executor.shutdown()
    assert 44 <= add_elapsed < 65
    assert http(base + f"/v1/sessions/{missed_session}")["status"] != "success"
    assert observed.running(instance)

    def operation_timeout():
        snapshot = data(http(base + ASSISTANT))["instance"]
        return snapshot if snapshot["phase"] == "failed" else None

    failed = wait(operation_timeout, "overall Wake timeout", seconds=92)
    assert failed["error"]["code"] == "timeout" and failed["generation"] == sleeping["generation"] + 1
    assert observed.running(instance)
    evidence.append({"case": "wake-timeout", "requestSeconds": elapsed, "addSeconds": round(add_elapsed, 2),
                     "operationSeconds": round(time.monotonic() - started, 2),
                     "computeRunning": True, "turnCreated": False})
    print("PASS Wake request and operation time out with no Turn and leave the started compute running", flush=True)
    http(faults + "/fault/restore")
    def late_registration():
        snapshot = data(http(base + ASSISTANT))["instance"]
        return snapshot if snapshot["phase"] == "ready" else None

    ready = wait(late_registration, "late registration", seconds=45)
    assert ready["generation"] == failed["generation"] and http(base + f"/v1/sessions/{missed_session}")["status"] != "success"
    assert len(data(http(history))["data"]) == 2
    assert not data(http(base + "/v1/message-queue/list", {"sessionId": session}))["messages"]
    evidence.append({"case": "late-registration", "generation": ready["generation"], "turnReplayed": False})

    previous_id = observed.identity(observed.compute(instance))
    http(faults + "/fault/drop")
    offline = wait(lambda: phase(base, "offline"), "offline before Reset")
    data(action("reset", offline))
    wait(lambda: phase(base, "waitingForRegistration"), "replacement starts while registration is cut")
    replacement = wait(lambda: observed.replacement(instance, previous_id), "replacement compute")
    assert observed.home(instance) == volume
    http(faults + "/fault/restore")
    ready = wait(lambda: phase(base, "ready"), "offline Reset registration", seconds=45)
    assert ready["nodeId"] == node and ready["instanceId"] == instance
    assert observed.execute(replacement, "/bin/bash", "-ec", 'cat "$TALOS_HOME/e2e-retain"') == "t"
    llm = data(http(base + f"/v1/llm?nodeId={node}"))["config"]
    assert llm["custom_providers"][MODEL_PROVIDER]["base_url"] == worker_model["custom_providers"][MODEL_PROVIDER]["base_url"]
    assert data(http(base + f"/v1/sessions/{session}"))["session"]["nodeId"] == node
    evidence.append({"case": "offline-reset", "newCompute": True, "sameHome": True,
                     "sameNode": True, "fileRetained": True, "providerRetained": True, "sessionRetained": True})
    if probe := os.environ.get("TALOS_E2E_TALO_DESKTOP_PROBE"):
        subprocess.run([probe, base, node, str(REPORT), "after-reset"], check=True, timeout=100)
        wait(lambda: phase(base, "ready"), "ready after replacement desktop")
    verify_retry_wake(base, session, node)
    evidence.append({"case": "retry-wake", "tamperedStayedAsleep": True, "validRetryCompleted": True})
    (REPORT / "managed-talo-recovery.json").write_text(json.dumps(evidence, indent=2))
    print("PASS offline Reset replaces compute and preserves Home, Computer, model configuration and Session", flush=True)


def verify_retry_wake(base, session, node):
    def terminal(turn):
        url = base + f"/v1/sessions/{session}/events?limit=1000&turn_id={turn['turnId']}"
        request = urllib.request.Request(url, headers={"Authorization": f"Bearer {TOKEN}"})
        with urllib.request.urlopen(request, timeout=45) as response:
            for event, line in agent_frames(response):
                if event["payload"]["type"] in TERMINAL_EVENTS:
                    return event["payload"]["type"], json.loads(line[6:])
        raise AssertionError("Missing terminal event")

    sleeping = wait(lambda: phase(base, "sleeping"), "sleep before follow-up", seconds=65)
    payload = {"sessionId": session, "input": {"content": [{"type": "text", "text": "TALO_FAIL_ONCE"}]}}
    attempt = data(http(base + "/v1/turns/start", {**payload, "nodeId": node}))
    assert phase(base, "ready")["generation"] == sleeping["generation"] + 1
    status, event = terminal(attempt)
    assert status == "turnFailed" and event.get("retryWakeToken"), status
    sleeping = wait(lambda: phase(base, "sleeping"), "sleep before retry", seconds=65)
    retry = {**payload, "clientMessageId": "retry-wake", "retryOfMessageId": attempt["messageId"],
             "retryWakeToken": event["retryWakeToken"]}
    url = base + "/v1/turns/retry"
    rejected = http(url, {**retry, "retryOfMessageId": "another-source"})
    assert rejected["error"]["code"] == "retrySourceMismatch", rejected
    assert phase(base, "sleeping")["generation"] == sleeping["generation"]
    accepted = data(http(url, retry))
    assert phase(base, "ready")["generation"] == sleeping["generation"] + 1
    assert terminal(accepted)[0] == "turnCompleted"
    assert data(http(url, retry)) == accepted
    sleeping = wait(lambda: phase(base, "sleeping"), "sleep after retry", seconds=65)
    assert data(http(url, retry)) == accepted
    assert phase(base, "ready")["generation"] == sleeping["generation"] + 1
    history = data(http(base + f"/v1/sessions/{session}/history"))["data"]
    assert sum(turn["identity"]["turnId"] == accepted["turnId"] for turn in history) == 1
    sleeping = wait(lambda: phase(base, "sleeping"), "sleep after retry replay", seconds=65)
    stale = http(url, {**retry, "clientMessageId": "retry-stale"})
    assert stale["error"]["code"] == "retrySourceMismatch", stale
    assert phase(base, "sleeping")["generation"] == sleeping["generation"]
    print("PASS follow-up and verified retry wake a sleeping Talo, unrelated sources stay asleep", flush=True)


def server_healthy(container, base):
    if docker("inspect", "--format", "{{.State.Status}}", container) == "exited":
        raise AssertionError("Talo Server exited before accepting requests")
    return http(base + "/health")


def run_native_stage(files, base, rpc_port, issuer_port, stage):
    with ExitStack() as stack:
        home = Path(stack.enter_context(tempfile.TemporaryDirectory(prefix="talo-desktop-")))
        ingress = f"https://127.0.0.1:{free_port()}"
        cert = files / "server.crt"
        start_ingress(stack, home, ingress, base, rpc_port, cert, files / "server.key")
        profile = config(home, 8080, issuer_port)
        profile["cloud"].update(agent_base_url=ingress, agent_trusted_ca_file=str(cert))
        (home / "conf").mkdir()
        cfg = home / "conf/talos.yaml"
        cfg.write_text(yaml.safe_dump(profile))
        auth = home / "auth"
        auth.mkdir(mode=0o700)
        session = auth / "cloud-session.json"
        session.write_text(json.dumps({"schema_version": 2, "cloud_api_base_url": profile["cloud"]["api_base_url"],
            "access_token": TOKEN, "token_type": "Bearer", "expires_at_ms": int(time.time() * 1000)+3600000,
            "last_used_at_ms": int(time.time() * 1000), "user": ACCOUNTS[TOKEN]}))
        session.chmod(0o600)
        subprocess.run([sys.executable, str(ROOT / "talos-e2e/scripts/managed-talo/native_desktop.py"),
                        base, "", str(REPORT), stage], check=True, timeout=200,
                       env=dict(os.environ, TALOS_HOME=str(home), TALOS_CONFIG=str(cfg), TALOS_E2E_CHAT_VISIBLE=str(files / "native-chat-visible"),
                                TALOS_APP_SERVER_BIN=os.environ["TALOS_E2E_APP_SERVER_BIN"]))


def run_native_automation(files, base, rpc_port, issuer_port, server, model_url, worker_model):
    from automation_model_fixture import assert_selection

    instance = data(http(base + ASSISTANT))["instance"]
    node, session = instance["nodeId"], instance["conversationSessionId"]
    data(http(base + f"/v1/fs/directory?nodeId={node}&wakeIfSleeping=true"))
    # Keep the selected model identity while directing this Worker's calls to the controlled automation model.
    provider = worker_model["custom_providers"][MODEL_PROVIDER]
    provider["base_url"] = model_url
    data(http_response(base + f"/v1/llm?nodeId={node}", worker_model, method="PUT")[1])
    for stage, marker in AUTOMATION_MARKERS.items():
        run_native_stage(files, base, rpc_port, issuer_port, stage)
        snapshot = data(http(base + "/v1/automation/read", {"sessionId": session}))
        registered = snapshot["goal"] if stage == "goal" else next(iter(snapshot["loops"]))
        assert registered["status"] == "active", registered
        # Release the model only after the submitting Electron process exits.
        for gate in (("work-1",) if stage == "goal" else ("work-1", "declared")):
            docker("exec", server, "touch", f"/tmp/talo-e2e/automation/{marker}.release-{gate}")
        def settled():
            entries = data(http(base + "/v1/automation/list", {"sessionId": session, "scope": "ended"}))["data"]
            tasks = (entry["goal" if stage == "goal" else "loopTask"] for entry in entries if entry["type"] == stage)
            return next((task for task in tasks if task["id"] == registered["id"]), None)

        task = wait(settled, f"Server settled native {stage} after Electron closed")
        assert task["latestTurnId"] and task["sessionId"] == session, task
        if stage == "goal":
            assert task["status"] == "complete" and task["completionEvidence"] == "Controlled Goal work finished", task
        else:
            assert task["status"] == "stopped" and task["stopReason"] == "modelStopped", task
        prompt = native_automation_prompt(stage)
        history = data(http(base + f"/v1/sessions/{session}/history"))["data"]
        user_inputs = ([block["content"]["data"] for block in message["blocks"] if block["content"]["type"] == "userContent"]
                       for turn in history for message in turn["result"]["result"]["messages"] if message["role"] == "user")
        original, = [content for content in user_inputs if {"type": "text", "text": prompt} in content]
        assert_selection(original, stage, prompt)
        print(f"PASS native {stage} {task['id']} settled on Server after Electron closed: {task['status']}", flush=True)


def run(files, parity=False, native=False):
    files.chmod(0o755)
    run_id = uuid.uuid4().hex[:10]
    registry, server = f"talo-e2e-registry-{run_id}", f"talo-e2e-server-{run_id}"
    instances = []
    tag = None
    try:
        docker("run", "-d", *container_args(registry), "--publish", "127.0.0.1::5000", REGISTRY_IMAGE)
        registry_address = docker("port", registry, "5000/tcp")
        def registry_ready():
            with urllib.request.urlopen(f"http://{registry_address}/v2/", timeout=2) as response:
                return response.status == 200

        wait(registry_ready, "disposable registry")
        # The Engine trusts loopback registries. The API requires an actual immutable manifest digest.
        tag = f"{registry_address}/talo-e2e-worker:fixture"
        docker("tag", WORKER_IMAGE, tag)
        docker("push", tag)
        digests = json.loads(docker("image", "inspect", tag, "--format", "{{json .RepoDigests}}"))
        pinned_worker = next(item for item in digests if item.startswith(tag.rsplit(":", 1)[0] + "@sha256:"))
        gateway = docker("network", "inspect", "bridge", "--format", "{{(index .IPAM.Config 0).Gateway}}")
        rpc_port, model_port = free_port(), free_port()
        http_binding = f"127.0.0.1:{free_port()}:8080" if parity else "127.0.0.1::8080"
        fault_port = free_port()
        recovery_args = ["--publish", f"127.0.0.1:{fault_port}:18080",
                         "--env", "TALOS_E2E_TALO_RECOVERY=1"] if RECOVERY else []
        if native:
            automation_port = free_port()
            recovery_args += ["--publish", f"{gateway}:{automation_port}:18081", "--env", "TALOS_E2E_NATIVE_AUTOMATION=1"]
            recovery_args += ["--publish", f"127.0.0.1:{rpc_port}:9443",
                              "--publish", f"127.0.0.1:{fault_port}:18080"]
        ingress_port = 9444 if RECOVERY else 9443
        worker_model = server_files(files, gateway, rpc_port, model_port, pinned_worker)
        socket_mount = f"type=bind,src={SOCKET},dst=/var/run/docker.sock"
        gid = docker("run", "--rm", "--network", "none", "--mount", socket_mount, SERVER_IMAGE,
                     "stat", "-Lc", "%g", "/var/run/docker.sock")
        mounts = [
            "--mount", socket_mount,
            "--mount", f"type=bind,src={ROOT / 'talos-e2e'},dst=/workspace/talos-e2e,readonly",
            "--mount", f"type=bind,src={files},dst=/fixture,readonly",
        ]
        if web := os.environ.get("TALOS_WEBUI_DIR"):
            mounts += ["--mount", f"type=bind,src={Path(web).resolve()},dst=/fixture-web,readonly",
                       "--env", "TALOS_WEBUI_DIR=/fixture-web"]
        if binary := os.environ.get("TALOS_E2E_TALO_SERVER_BIN"):
            mounts += [
                "--mount", f"type=bind,src={Path(binary).resolve()},dst=/opt/talos/bin/talos-server,readonly",
                "--mount", f"type=bind,src={ROOT / 'conf/migrations'},dst=/opt/talos/conf/migrations,readonly",
            ]
        docker("run", "-d", *container_args(server), "--group-add", gid, *mounts,
               "--publish", http_binding, "--publish", f"{gateway}:{rpc_port}:{ingress_port}",
               "--publish", f"{gateway}:{model_port}:18080", *recovery_args,
               "--security-opt", "no-new-privileges:true", "--security-opt",
               "seccomp=" + str(ROOT / "deploy/docker/talos-server/chromium-seccomp.json"),
               "--shm-size", "1g", "--env", "TALOS_CONFIG=/fixture/talos.yaml",
               "--env", "TALOS_HOME=/home/talos/.talos",
               "--env", "TALOS_E2E_TMP_ROOT=/tmp/talo-e2e",
               "--env", "TALOS_SCENARIO_REPORT_DIR=/tmp/talo-e2e",
               "--env", "PYTHONPATH=/workspace/talos-e2e/scripts:/workspace/talos-e2e/scripts/browser-runtime",
               SERVER_IMAGE, "python3", "-c", FIXTURE_PROGRAM)
        base = "http://" + docker("port", server, "8080/tcp")
        wait(lambda: server_healthy(server, base), "Server health")
        restart = None
        if parity:
            from managed_talo_personal import docker_personal
            docker_personal(files, base, worker_model, WORKER_IMAGE, docker, container_args)

            def restart():
                docker("restart", server)
                wait(lambda: server_healthy(server, base), "Server restart")

        def desktop_stage(stage):
            if stage == "automation":
                run_native_automation(files, base, rpc_port, fault_port, server,
                                      f"http://{gateway}:{automation_port}/v1", worker_model)
            else:
                run_native_stage(files, base, rpc_port, fault_port, stage)

        exercise(base, instances, worker_model, f"http://127.0.0.1:{fault_port}", DockerObservations(), restart,
                 native_stage=desktop_stage if native else None)

    finally:
        (REPORT / "managed-talo-server.log").write_text(docker("logs", server, check=False))
        docker("rm", "-fv", server, check=False)
        for instance in instances:
            for kind in ("container", "volume"):
                for resource in managed_resource(kind, instance):
                    if kind == "container":
                        (REPORT / f"managed-talo-worker-{resource}.log").write_text(docker("logs", resource, check=False))
                    docker(kind, "rm", *(["-f"] if kind == "container" else []), resource, check=False)
        if tag:
            docker("image", "rm", tag, check=False)
        docker("rm", "-fv", registry, check=False)


if __name__ == "__main__":
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("--parity", action="store_true", help="Include personal registration and Server restart")
    parser.add_argument("--native", action="store_true", help="Initialize and view Talo in native Electron")
    args = parser.parse_args()
    if args.native:
        from fixture import MODEL
        MODEL["input"] = ["text", "image", "file"]
    tmp_root = Path(os.environ["TALOS_E2E_TMP_ROOT"])
    tmp_root.mkdir(parents=True, exist_ok=True)
    with tempfile.TemporaryDirectory(prefix="talo-e2e-", dir=tmp_root) as directory:
        run(Path(directory), args.parity, args.native)
