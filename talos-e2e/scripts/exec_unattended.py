"""Run the CLI's unattended lifecycle against a controlled loopback provider."""

from contextlib import ExitStack
import hashlib
import json
import os
from pathlib import Path
import shlex
import sqlite3
import subprocess
import sys
import threading
import time
from uuid import uuid4

import yaml

from cli_gateway import fixture_login
from model_protocol_fixture import MODEL, chat_chunks, prepare
from automation_observation import events as execution_events, node_database

_MOCK_PY = Path(__file__).resolve().parents[2] / "talos-rs/crates/common/llm/mock/python"
if str(_MOCK_PY) not in sys.path:
    sys.path.insert(0, str(_MOCK_PY))
from mockllm import MockLlmServer

METRICS_PREFIX = "TALOS_EXEC_METRICS "
PROVIDER = "chat-protocol-default"


DEPTH_CASES = ("admission-root", "admission-child", "admission-grandchild", "admission-great-grandchild")
SLOW_EFFECTS = {"reflection-timeout": "memory", "title-timeout": "title"}
EMPTY_TITLE_CASE = "empty-title-" + "界" * 40
CHECKPOINT_CASES = ("checkpoint-effects", "checkpoint-unreadable", *SLOW_EFFECTS, "title-error", EMPTY_TITLE_CASE)


def admission_chunks(case, history):
    level = DEPTH_CASES.index(case)
    at_limit = level == len(DEPTH_CASES) - 1
    target = ("child", "grandchild", "great_grandchild", "too_deep")[level]
    next_prompt = (*DEPTH_CASES[1:], "unexpected-beyond-admission")[level]
    results = [message for message in history if message["role"] == "tool"]
    if at_limit and results:
        response = json.loads(results[-1]["content"])
        assert response["ok"] is False and "3 child levels" in response["error"]["message"], response
    if not at_limit and len(results) == 2:
        outcome = json.loads(results[-1]["content"])["result"]["result"]["outcome"]
        assert outcome["status"] == "completed" and outcome["output"] == f"PROTOCOL_OK:call_{next_prompt}", outcome
    done = len(results) == (1 if at_limit else 2)
    chunks = chat_chunks("call_" + case, "off", done)
    if not done:
        name, args = ("spawn_agent", {"taskName": target, "prompt": next_prompt}) if not results else (
            "wait_agent", {"target": {"type": "directChild", "name": target}, "timeoutMs": 10000},
        )
        tool = chunks[0]["choices"][0]["delta"]["tool_calls"][0]
        tool.update(id=f"call_{case}_{len(results)}", function={"name": name, "arguments": json.dumps(args)})
    return chunks


class FixtureState:
    def __init__(self, workspace, database, node_db):
        self.gap_model_calls = 0
        self.workspace = workspace
        self.database = database
        self.node_database = node_db
        self.checkpoint_lag = False
        self.checkpoint_effects = []
        self.checkpoint_details = {}
        self.unreadable_session = None
        self.renamed_session = None
        self.holder_started = threading.Event()

    def delegate_chunks(self, call, messages):
        results = {message.get("tool_call_id"): message for message in messages
                   if message["role"] == "tool"}
        if f"{call}_wait" in results:
            assert (self.workspace / "child").read_text() == "tool-ran", results
            return chat_chunks(call, "off", True)
        if f"{call}_spawn" in results:
            name = "wait_agent"
            arguments = {"target": {"type": "directChild", "name": "inheritance"}, "timeoutMs": 10000}
            call_id = f"{call}_wait"
        else:
            name = "spawn_agent"
            arguments = {"taskName": "inheritance", "prompt": "child"}
            call_id = f"{call}_spawn"
        chunks = chat_chunks(call_id, "off", False)
        chunks[0]["choices"][0]["delta"]["tool_calls"][0]["function"] = {
            "name": name, "arguments": json.dumps(arguments),
        }
        return chunks

    def handle(self, req):
        body = req["body"]
        if not body.get("stream"):
            content = "CLI fixture"
            user_input = body["messages"][-1].get("content")
            if isinstance(user_input, str) and user_input.startswith("{"):
                prompt = json.loads(user_input)
                if "userMessage" in prompt:
                    case, answer, effect = prompt["userMessage"], prompt["assistantResponse"], "memory"
                else:
                    case, answer, effect = prompt.get("user_message"), prompt.get("assistant_response"), "title"
                if case in CHECKPOINT_CASES:
                    if effect == "title":
                        # Terminal delivery must not let CLI shutdown cancel product effects.
                        time.sleep(0.2)
                    self.checkpoint_effects.append((case, effect, answer))
                    content = '{"operation":"noop"}' if effect == "memory" else "Checkpoint effects verified"
                    if effect == "title" and case == "title-error":
                        return {"status": 400, "json": {"error": {"message": "Controlled title failure", "type": "invalid_request_error"}}}
                    if effect == "title" and case == EMPTY_TITLE_CASE:
                        # Simulate a manual rename while title generation is in flight.
                        with sqlite3.connect(self.database) as db:
                            db.execute("UPDATE sessions SET title='Manual title' WHERE session_key=?", (self.renamed_session,))
                        return {"text": "   "}
                    if SLOW_EFFECTS.get(case) == effect:
                        # Hold only this request beyond the 20s post-turn deadline.
                        return {"text": content, "delay_ms": 70000}
            return {"text": content}
        history = body["messages"]
        user_index = max(i for i, message in enumerate(history) if message["role"] == "user")
        case = history[user_index]["content"]
        if case == "hold-for-owner-crash":
            self.holder_started.set()
            return {"content_type": "text/event-stream", "chunks": [{"delay_ms": 0, "data": ""}], "wait_for_disconnect": True}
        call = "call_" + case
        if case in ("fail", "???"):
            return {"status": 400, "json": {"error": {"message": "Controlled provider failure", "type": "invalid_request_error"}}}
        if case == "projection-gap":
            self.gap_model_calls += 1
            chunks = chat_chunks(call, "off", True)
        elif case in DEPTH_CASES:
            chunks = admission_chunks(case, history[user_index:])
        elif case == "delegate":
            chunks = self.delegate_chunks(call, history[user_index:])
        elif case in CHECKPOINT_CASES:
            if case == "checkpoint-unreadable":
                # Rewind a committed product delivery checkpoint while the execution runs.
                with sqlite3.connect(self.database) as db:
                    old = db.execute("SELECT delivered_offset FROM sessions WHERE session_key=?",
                                     (self.unreadable_session,)).fetchone()
                    assert old and old[0] > 0, old
                    db.execute("UPDATE sessions SET delivered_offset=0 WHERE session_key=?",
                               (self.unreadable_session,))
                    assert db.execute("SELECT delivered_offset FROM sessions WHERE session_key=?",
                                      (self.unreadable_session,)).fetchone() == (0,)
                self.checkpoint_lag = True
            chunks = chat_chunks(call, "off", True)
        else:
            done = case in {"seed", "recovered", "recovered-again"} or any(
                message.get("tool_call_id") == call for message in history[user_index:]
            )
            marker = shlex.quote(str(self.workspace / case))
            command = f"test ! -s {marker} && printf tool-ran > {marker}"
            chunks = chat_chunks(call, "off", done, command=command)
        return {"sse": chunks}


def check_replay_after_execution_commit(server, environment, workspace, run):
    session = str(uuid4())
    node_db = node_database(environment["TALOS_HOME"])
    with sqlite3.connect(server.database) as product:
        # Retain the execution terminal while rejecting its delivery checkpoint.
        product.execute("""CREATE TRIGGER hold_terminal_projection BEFORE UPDATE OF delivered_offset ON sessions
            WHEN NEW.delivered_offset>OLD.delivered_offset AND EXISTS(
                SELECT 1 FROM execution_events WHERE session_id=NEW.session_key AND event_offset=NEW.delivered_offset AND settlement_json IS NOT NULL)
            BEGIN SELECT RAISE(FAIL, 'settlement delivery unavailable'); END""")
        command = [environment["TALOS_E2E_CLI_BIN"], "exec", "--session", session,
                   "--model", f"{PROVIDER}:{MODEL}", "--request-id", "gap-request", "projection-gap"]
        owner = subprocess.Popen(command, env=environment, cwd=workspace,
                                 stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        try:
            with sqlite3.connect(node_db) as node_conn:
                deadline = time.monotonic() + 30
                while True:
                    row = node_conn.execute("""SELECT turn_id,event_offset FROM execution_events WHERE session_id=?
                        AND json_extract(settlement_json, '$.type')='finished'""", (session,)).fetchone()
                    if row:
                        break
                    assert time.monotonic() < deadline, "Execution did not commit the terminal result"
                    time.sleep(.05)
            assert not product.execute("SELECT 1 FROM execution_events WHERE session_id=? AND settlement_json IS NOT NULL AND settled=1", (session,)).fetchone()
            delivered = product.execute("SELECT delivered_offset FROM sessions WHERE session_key=?", (session,)).fetchone()
            assert delivered and delivered[0] < row[1], (delivered, row)
        finally:
            owner.kill()
            owner.wait(timeout=10)
            product.execute("DROP TRIGGER hold_terminal_projection")
    replay = run("projection-gap", 0, session, "--request-id", "gap-request")
    assert json.loads(replay.stdout.splitlines()[-1])["turnId"] == row[0]
    assert server.gap_model_calls == 1, server.gap_model_calls


def exercise(root, work, report):
    workspace = work / "workspace"
    workspace.mkdir()
    home = work / "home"
    config = home / "conf/talos.yaml"
    config.parent.mkdir(parents=True)
    server = FixtureState(workspace, home / "data/talos.db", node_database(home))
    with MockLlmServer(server.handle) as mock, ExitStack() as stack:
        prepare(root / "conf/talos-dev.yaml", config, mock.port, work / "plan.tsv")
        settings = yaml.safe_load(config.read_text())
        settings["gateway"]["auth"] = False
        settings["llm"]["custom_providers"][PROVIDER]["http_timeouts"].update(
            response_secs=40, stream_idle_secs=40, stream_total_secs=45)
        settings["agent"]["kernel"]["tools"]["sandbox_policy"]["user_permission_mode"] = "ask_for_approval"
        settings["agent"]["kernel"]["plugins"]["sources"] = []
        config.write_text(yaml.safe_dump(settings))
        environment = dict(os.environ, TALOS_HOME=str(home), TALOS_CONFIG=str(config),
                           TALOS_RESOURCE_DIR=str(root), TALOS_TUI_NO_BROWSER="1")
        stack.enter_context(fixture_login(environment))
        original = config.read_bytes()

        def run(case, expected, session, *flags, evidence_name=None):
            evidence_name = evidence_name or case
            trace_file = report / f"{evidence_name}.trajectory.json"
            transcript_file = report / f"{evidence_name}.transcript.json"
            if case == "new":
                flags = (*flags, "--transcript", str(transcript_file))
            result = subprocess.run(
                [environment["TALOS_E2E_CLI_BIN"], "exec", "--session", session,
                 "--model", f"{PROVIDER}:{MODEL}", "--trajectory", str(trace_file), *flags, case],
                env=environment, cwd=workspace, capture_output=True, text=True,
                timeout=32 if case in SLOW_EFFECTS else 25)
            (report / f"{evidence_name}.stdout.txt").write_text(result.stdout)
            (report / f"{evidence_name}.stderr.txt").write_text(result.stderr)
            assert result.returncode == expected, (case, result.returncode, result.stderr)
            if case in CHECKPOINT_CASES:
                with sqlite3.connect(server.node_database) as db:
                    outcome, = db.execute(
                        "SELECT json_extract(result_json,'$.outcome') FROM session_title_results WHERE session_id=?",
                        (session,)).fetchone()
                    notices = [json.loads(row[0]) for row in db.execute(
                        "SELECT notice_json FROM timeline WHERE session_id=? AND notice_json IS NOT NULL", (session,))]
                history = execution_events(server.node_database, session)
                user_messages = [event["payload"]["data"] for event in history
                                 if event["payload"]["type"] == "messageCompleted"
                                 and event["payload"]["data"]["role"] == "user"]
                assert len(user_messages) == (2 if case in ("title-error", EMPTY_TITLE_CASE) else 1), user_messages
                server.checkpoint_details[case] = {"outcome": json.loads(outcome), "notices": notices}
                if case == "checkpoint-unreadable":
                    server.checkpoint_details[case]["userStatus"] = user_messages[0]["status"]
                (report / f"{case}.checkpoint.json").write_text(json.dumps(server.checkpoint_details[case]))

            lines = result.stderr.splitlines()
            records = [line[len(METRICS_PREFIX):] for line in lines
                       if line.startswith(METRICS_PREFIX)]
            assert len(records) == 1 and METRICS_PREFIX not in result.stdout, result
            if expected != 1:
                rounds = {"new": 2, "enable": 2, "saved": 2, "delegate": 3, DEPTH_CASES[0]: 3}.get(case, 1)
                usage = json.loads(records[0])["usage"]
                assert usage["input_tokens"] == 100 * rounds, usage
                assert usage["output_tokens"] == 10 * rounds, usage
                assert usage["total_tokens"] == 110 * rounds, usage
            trace = json.loads(trace_file.read_text())
            if expected == 3:
                assert trace is None, trace
            else:
                assert set(trace) == {"identity", "clockSegments", "data", "nextCursor"}, trace
                assert trace["identity"]["sessionId"] == session and trace["nextCursor"] is None, trace
            if expected == 0:
                stdout_lines = result.stdout.splitlines()
                assert stdout_lines[0] == f"PROTOCOL_OK:call_{case}", result.stdout
                status = json.loads(stdout_lines[-1])
                assert status["sessionId"] == session and status["status"] == "completed", status
                requests = [entry["request"] for entry in trace["data"]
                            if entry["type"] == "modelRequest"]
                assert len(requests) == rounds, trace
                assert all(req["callRecords"][0]["metrics"]["ttftMs"] is not None for req in requests), trace
                if rounds == 2:
                    tool, = [line for line in lines if line.startswith("TOOL_CALL_COMPLETED ")]
                    assert "internal=Bash is_error=false" in tool
                    assert json.loads(tool.rsplit(" metrics=", 1)[1])["executionDurationMs"] is not None
            if case == "new":
                transcript = transcript_file.read_text()
                contents = [block["content"] for block in json.loads(transcript)]
                assert contents[0]["type"] == "userContent", contents
                assert {"assistantText", "toolCall", "toolResult"} <= {item["type"] for item in contents}
                assert "controlled-loopback-key" not in transcript
            assert "controlled-loopback-key" not in trace_file.read_text()
            return result

        blocked = run("blocked", 3, str(uuid4()))
        assert "WAITING_FOR_INPUT " in blocked.stderr and "kind=approval" in blocked.stderr and "call_id=call_blocked" in blocked.stderr
        waiting = json.loads(blocked.stdout.splitlines()[-1])
        assert waiting["status"] == "waiting" and waiting["sessionId"], waiting
        assert not (workspace / "blocked").exists()
        failed_session = str(uuid4())
        run("fail", 1, failed_session)
        new = run("new", 0, str(uuid4()), "--dangerously-skip-permissions")
        assert "Saving Full Access" in new.stderr
        assert (workspace / "new").read_text() == "tool-ran"
        existing = str(uuid4())
        first = run("seed", 0, existing, "--request-id", "seed-request")
        replay = run("seed", 0, existing, "--request-id", "seed-request",
                     evidence_name="seed-replay")
        assert json.loads(replay.stdout.splitlines()[-1]) == json.loads(
            first.stdout.splitlines()[-1])
        check_replay_after_execution_commit(server, environment, workspace, run)
        run("enable", 0, existing, "--dangerously-skip-permissions")
        run("saved", 0, existing)
        assert (workspace / "enable").read_text() == (workspace / "saved").read_text() == "tool-ran"
        run("delegate", 0, str(uuid4()), "--dangerously-skip-permissions")
        assert (workspace / "child").read_text() == "tool-ran"
        run(DEPTH_CASES[0], 0, str(uuid4()))
        print("CASE subagent_admission PASS default depth=3 nested result delivered")
        readable_session = str(uuid4())
        server.unreadable_session = str(uuid4())
        run("checkpoint-effects", 0, readable_session)
        run("checkpoint-unreadable", 0, server.unreadable_session)
        assert sorted(server.checkpoint_effects) == [
            ("checkpoint-effects", "memory", "PROTOCOL_OK:call_checkpoint-effects"),
            ("checkpoint-effects", "title", "PROTOCOL_OK:call_checkpoint-effects"),
            ("checkpoint-unreadable", "memory", "PROTOCOL_OK:call_checkpoint-unreadable"),
            ("checkpoint-unreadable", "title", "PROTOCOL_OK:call_checkpoint-unreadable"),
        ], (server.checkpoint_effects, server.checkpoint_details)
        with sqlite3.connect(server.database) as db:
            # Same-Home composition shares one physical database and one execution index.
            assert db.execute("SELECT COUNT(*) FROM sqlite_master WHERE type='table' AND name='execution_events'").fetchone() == (1,)
            assert not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name IN ('agent_events','settlement_receipts','profile_turn_usage','session_dream_cursors')").fetchone()
            assert {row[0] for row in db.execute("SELECT name FROM sqlite_master WHERE type='table' AND name IN ('agent_nodes','agents','management_host_identity','projects','sessions')")} == {'agent_nodes','agents','management_host_identity','projects','sessions'}
            assert not db.execute("SELECT 1 FROM sqlite_master WHERE type='table' AND name IN ('execution_sessions','managed_workers','agent_bindings')").fetchone()
        titles = {session: server.checkpoint_details[case]["outcome"]["title"] for session, case in (
            (readable_session, "checkpoint-effects"), (server.unreadable_session, "checkpoint-unreadable"))}
        terminal = [event["payload"]["type"] for event in execution_events(server.node_database, server.unreadable_session)
                    if event["payload"]["type"] in ("turnCompleted", "turnFailed")]
        assert titles == {session: "Checkpoint effects verified"
                          for session in (readable_session, server.unreadable_session)}, titles
        assert server.checkpoint_lag and server.checkpoint_details["checkpoint-unreadable"]["userStatus"] == "completed", server.checkpoint_details
        assert terminal == ["turnCompleted"], terminal
        with sqlite3.connect(server.node_database) as node_conn:
            terminal_offset = node_conn.execute("""SELECT event_offset FROM execution_events WHERE session_id=?
                AND json_extract(settlement_json,'$.type')='finished' ORDER BY event_offset DESC LIMIT 1""",
                (server.unreadable_session,)).fetchone()
        with sqlite3.connect(server.database) as product:
            delivered = product.execute("SELECT delivered_offset FROM sessions WHERE session_key=?",
                                        (server.unreadable_session,)).fetchone()
        assert terminal_offset and delivered and delivered[0] >= terminal_offset[0], (delivered, terminal_offset)

        assert all(not details["notices"] for details in server.checkpoint_details.values()), server.checkpoint_details
        print("CASE checkpoint_completion_effects PASS Execution title and memory tolerate a stale product checkpoint")
        run("reflection-timeout", 0, str(uuid4()))
        assert ("reflection-timeout", "memory", "PROTOCOL_OK:call_reflection-timeout") in server.checkpoint_effects
        assert server.checkpoint_details["reflection-timeout"]["outcome"]["title"] == "Checkpoint effects verified"
        assert any("Memory reflection timed out" in log.read_text()
                   for log in (home / "logs").glob("talos.log*")), "Missing reflection timeout warning"
        print("CASE reflection_timeout PASS main answer and title survived the reflection timeout")
        run("title-timeout", 0, str(uuid4()))
        run("title-error", 0, failed_session)
        server.renamed_session = str(uuid4())
        # The first input has no usable title after normalization.
        run("???", 1, server.renamed_session, evidence_name="untitleable-input")
        run(EMPTY_TITLE_CASE, 0, server.renamed_session)
        for case, expected in [("title-timeout", "title-timeout"), ("title-error", "fail"),
                               (EMPTY_TITLE_CASE, EMPTY_TITLE_CASE[:48])]:
            outcome = server.checkpoint_details[case]["outcome"]
            assert outcome == {"type": "generated", "title": expected}, outcome
        with sqlite3.connect(server.database) as db:
            assert db.execute("SELECT title FROM sessions WHERE session_key=?",
                              (server.renamed_session,)).fetchone() == ("Manual title",)
        warnings = [line for log in (home / "logs").glob("talos.log*")
                    for line in log.read_text().splitlines()
                    if "WARN" in line and "Falling back to user input" in line]
        assert len(warnings) == 3, len(warnings)
        print("CASE title_fallback PASS timeout, error and empty title preserve the answer and manual rename")
        assert config.read_bytes() == original
        # Seed an unowned due Loop in the isolated database. The unrelated
        # exec stays alive across scan ticks while the fixture holds its model.
        loop_id = "unowned-due-loop"
        due = int(time.time()) - 1
        database = server.node_database
        with sqlite3.connect(database) as db:
            binding = db.execute("SELECT context_json FROM automation_sessions WHERE session_id=?",
                                 (existing,)).fetchone()
            assert binding and json.loads(binding[0])["session"]["session_id"] == existing, binding
            body = {"id": loop_id, "sessionId": existing, "prompt": "Unrelated Loop work",
                    "schedule": {"type": "fixedInterval", "minutes": 2}, "configRevision": 1,
                    "status": "active", "stopReason": None, "reason": None, "nextDueAt": due,
                    "latestTurnId": None, "createdAt": due - 60, "updatedAt": due - 60}
            db.execute("""INSERT INTO automation_definitions(id,session_id,kind,body)
                VALUES (?,?,'loop',?)""", (loop_id, existing, json.dumps(body)))
        crash_session = str(uuid4())
        command = [environment["TALOS_E2E_CLI_BIN"], "exec", "--session", crash_session,
                   "--model", f"{PROVIDER}:{MODEL}"]
        holder = subprocess.Popen(
            [*command, "hold-for-owner-crash"], env=environment, cwd=workspace,
            stdout=subprocess.PIPE, stderr=subprocess.PIPE, text=True)
        marker_path = (home / "data/execution-admission"
                       / f"{hashlib.sha256(crash_session.encode()).hexdigest()}.json")
        try:
            assert server.holder_started.wait(timeout=20), "owner never reached the fixture model"
            marker = json.loads(marker_path.read_text())
            assert marker["active"] and marker["cleanup_confirmed"] is False, marker
            competing = subprocess.run(
                [*command, "competing"], env=environment, cwd=workspace,
                capture_output=True, text=True, timeout=15)
            (report / "competing.stderr.txt").write_text(competing.stderr)
            assert competing.returncode == 4, competing.stderr
            plugin = work / "running-turn-mcp.json"
            plugin.write_text(json.dumps({
                "name": "while-running", "transport": {
                    "type": "streamable_http", "url": "http://127.0.0.1:1",
                },
            }))
            install = subprocess.run(
                [environment["TALOS_E2E_CLI_BIN"], "plugin", "mcp", "add", "--file", str(plugin)],
                env=environment, cwd=workspace, capture_output=True, text=True, timeout=15)
            (report / "running-turn-plugin.stdout.txt").write_text(install.stdout)
            (report / "running-turn-plugin.stderr.txt").write_text(install.stderr)
            # Publication uses the Plugin transaction while the Turn retains its Session.
            assert install.returncode == 0, install.stderr
            installed = json.loads(install.stdout)["install"]
            assert installed["enabled"] and installed["name"] == "while-running", installed
            listed = subprocess.run(
                [environment["TALOS_E2E_CLI_BIN"], "plugin", "mcp", "list"],
                env=environment, cwd=workspace, capture_output=True, text=True, timeout=15)
            assert listed.returncode == 0, listed.stderr
            assert any(p["id"] == installed["plugin_id"] for p in json.loads(listed.stdout)["plugins"])
            denied = subprocess.run(
                [environment["TALOS_E2E_CLI_BIN"], "goal", "--session", existing, "start", "no scheduler"],
                env=environment, cwd=workspace, capture_output=True, text=True, timeout=15)
            assert denied.returncode == 1 and "cannot schedule" in denied.stderr.lower(), denied.stderr
            time.sleep(2)
            assert holder.poll() is None, "owner exited before two scan ticks"
            with sqlite3.connect(database) as db:
                unchanged = db.execute(
                    "SELECT json_extract(body,'$.nextDueAt') FROM automation_definitions WHERE id=?", (loop_id,)).fetchone()
            assert unchanged == (due,), unchanged
        finally:
            if holder.poll() is None:
                holder.kill()
            holder_stdout, holder_stderr = holder.communicate(timeout=10)
            (report / "killed-owner.stdout.txt").write_text(holder_stdout)
            (report / "killed-owner.stderr.txt").write_text(holder_stderr)
        assert holder.returncode == -9, holder_stderr
        listed = subprocess.run(
            [environment["TALOS_E2E_CLI_BIN"], "plugin", "mcp", "list"],
            env=environment, cwd=workspace, capture_output=True, text=True, timeout=15)
        assert listed.returncode == 1 and "No matching local Talos Gateway" in listed.stderr, listed.stderr
        run("recovered", 0, crash_session)
        run("recovered-again", 0, crash_session)
        recovered_marker = json.loads(marker_path.read_text())
        assert recovered_marker["active"] != marker["active"], recovered_marker
        failures = [event["payload"]["data"] for event in execution_events(database, crash_session)
                    if event["turn_id"] == marker["active"]["turnId"] and event["payload"]["type"] == "turnFailed"]
        assert len(failures) == 1
        recovered_failure = failures[0]
        assert recovered_failure["error"]["code"] == "cancelled", recovered_failure
        assert recovered_failure["retryable"] is True, recovered_failure
        print("CASE exec_unattended PASS waiting=3 failure=1 completion=0 usage=stderr permission=session-and-child held=4 request_id=replayed sigkill=recovered unrelated_loop=untouched plugin=published_while_owner_active")


if __name__ == "__main__":
    exercise(*map(Path, sys.argv[1:]))
