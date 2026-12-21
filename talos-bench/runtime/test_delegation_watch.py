from pathlib import Path
import json
import hashlib
import sqlite3
import subprocess
import sys
from tempfile import TemporaryDirectory
import unittest
from unittest.mock import patch

from delegation_watch import capture_events, collaboration_snapshot, record_events, wait, worktree_signature


def create_journal(db):
    db.executescript("""
        CREATE TABLE execution_sessions(session_id TEXT PRIMARY KEY,generation INTEGER,retired INTEGER,active_turn_id TEXT);
        CREATE TABLE child_sessions(session_id TEXT PRIMARY KEY,agent_path TEXT);
        CREATE TABLE execution_events(event_offset INTEGER PRIMARY KEY,session_id TEXT,generation INTEGER,turn_id TEXT,
            sequence INTEGER,body_offset INTEGER,body_bytes INTEGER,event_kind TEXT,settlement_json TEXT,capture_json TEXT);
        CREATE TABLE timeline(session_id TEXT,generation INTEGER,turn_id TEXT,event_seq INTEGER,worker_offset INTEGER,notice_json TEXT);
        CREATE TABLE turn_checkpoints(session_id TEXT,generation INTEGER,turn_id TEXT,cancellation_requested INTEGER);
        CREATE TABLE turn_usage(session_id TEXT,turn_id TEXT,usage_kind TEXT,finalized INTEGER,usage_available INTEGER,
            input_tokens INTEGER,output_tokens INTEGER,cache_read_input_tokens INTEGER,cache_creation_input_tokens INTEGER);
    """)


def add_session(db, session, path, active=None):
    db.execute("INSERT INTO execution_sessions VALUES (?,0,0,?)", (session, active))
    db.execute("INSERT INTO child_sessions VALUES (?,?)", (session, path))


def add_event(db, database, session, turn, sequence, event_seq, payload, *, generation=0, settlement=None):
    directory = database.parent / "worker/execution.sqlite.history"
    directory.mkdir(parents=True, exist_ok=True)
    path = directory / f"{hashlib.sha256(session.encode()).hexdigest()}-{generation}.jsonl"
    event = {"identity": {"sessionId": session, "turnId": turn}, "sequence": sequence,
             "occurredAt": 1, "payload": payload}
    body = json.dumps(event).encode()
    with path.open("ab") as log:
        offset = log.tell()
        log.write(body + b"\n")
    kind = payload["type"] if payload["type"] != "turnFailed" else None
    db.execute("INSERT INTO execution_events VALUES (?,?,?,?,?,?,?,?,?,NULL)",
               (event_seq, session, generation, turn, sequence, offset, len(body), kind, json.dumps(settlement)))
    db.execute("INSERT INTO timeline VALUES (?,?,?,?,?,NULL)", (session, generation, turn, event_seq, event_seq))


class DelegationWatchTest(unittest.TestCase):
    def test_only_current_worker_generation_contributes_progress_and_events(self):
        with TemporaryDirectory() as directory:
            database = Path(directory) / "data/talos.db"
            database.parent.mkdir()
            with sqlite3.connect(database) as db:
                create_journal(db)
                add_session(db, "child", "/root/a/b")
                add_event(db, database, "child", "old", 1, 1, {"type": "turnCompleted"},
                          settlement={"type": "finished"})
                db.execute("UPDATE execution_sessions SET generation=1")
                add_event(db, database, "child", "new", 1, 2, {"type": "turnStarted"}, generation=1)
                add_event(db, database, "child", "new", 2, 3, {"type": "turnFailed", "data": {
                    "error": {"code": "internalError", "message": "Private failure detail"}}},
                          generation=1, settlement={"type": "finished"})
            old_log = database.parent / "worker/execution.sqlite.history" / f"{hashlib.sha256(b'child').hexdigest()}-0.jsonl"
            old_log.unlink()
            self.assertEqual(collaboration_snapshot(database),
                             {"childSessions": 1, "maxDepth": 2, "childTurns": {"turnFailed": 1}})
            output = Path(directory) / "events.json"
            capture_events(database, output)
            result = json.loads(output.read_text())
            self.assertEqual([row[4] for row in result["events"]], ["turnStarted", "turnFailed"])
            self.assertEqual(result["events"][-1][9], "internalError")
            self.assertNotIn("Private failure detail", output.read_text())

    def test_mismatched_worker_record_is_reported_without_exporting_private_data(self):
        from io import StringIO
        with TemporaryDirectory() as directory:
            database = Path(directory) / "data/talos.db"
            database.parent.mkdir()
            with sqlite3.connect(database) as db:
                create_journal(db)
                add_session(db, "child", "/root/a")
                add_event(db, database, "child", "turn", 1, 1, {"type": "turnStarted"})
                db.execute("UPDATE execution_events SET sequence=2")
            evidence = StringIO()
            output = Path(directory) / "events.json"
            record_events(database, output, evidence)
            self.assertEqual(json.loads(evidence.getvalue()), {"captureError": "invalidWorkerEvent"})
            self.assertFalse(output.exists())

    def test_task_without_git_or_declared_paths_has_no_progress_signal(self):
        with TemporaryDirectory() as directory:
            self.assertIsNone(worktree_signature(Path(directory), []))

    def test_stops_running_process_and_records_recursive_growth(self):
        with TemporaryDirectory() as directory:
            home = Path(directory)
            database = home / "data/talos.db"
            database.parent.mkdir()
            with sqlite3.connect(database) as db:
                create_journal(db)
                db.execute("INSERT INTO turn_usage VALUES ('0', 'child', 'turn', 1, 1, 100, 3, 0, 0)")
                for i in range(12):
                    add_session(db, str(i), f"/root/a/b/c/{i}", "child" if i == 0 else None)
                tool_event = {"type": "messageBlockCompleted", "data": {"block": {"content": {
                    "type": "toolCall", "data": {"name": "spawn_agent", "callId": "spawn-1",
                                                "arguments": "Excluded from diagnostics"},
                }}}}
                add_event(db, database, "0", "child", 1, 1, tool_event)
                result_event = {"type": "messageBlockCompleted", "data": {"block": {"content": {
                    "type": "toolResult", "data": {"callId": "spawn-1", "isError": False,
                                                  "metrics": {"executionDurationMs": 12, "queueDurationMs": 3}},
                }}}}
                add_event(db, database, "0", "child", 2, 2, result_event)
                add_event(db, database, "0", "child", 3, 3, {"type": "messageCompleted"})
                warning = {"occurredAt": 1, "notice": {"level": "warning", "content": {"type": "error", "data": {
                    "code": "runCleanupUnconfirmed", "message": "Excluded private warning details",
                }}}}
                db.execute("INSERT INTO timeline VALUES ('0',0,'child',4,NULL,?)", (json.dumps(warning),))
                usage = {"input_tokens": 100, "output_tokens": 3, "cache_read_input_tokens": 0,
                         "cache_creation_input_tokens": 0}
                metrics = {"type": "metricsUpdated", "data": {"modelRounds": 1, "usage": usage}}
                add_event(db, database, "0", "child", 5, 5, metrics)
                first_call_usage = {**usage, "input_tokens": 40, "output_tokens": 1}
                second_call_usage = {**usage, "input_tokens": 60, "output_tokens": 2,
                                     "cache_creation_input_tokens": None}
                supplement = {"requests": [{"request": {"callRecords": [
                    {"metrics": {"usage": first_call_usage}}, {"metrics": {"usage": second_call_usage}},
                ]}}]}
                db.execute("UPDATE execution_events SET capture_json = ? WHERE event_offset = 1",
                           (json.dumps(supplement),))
            paths = ["submission"]
            submission = home / paths[0] / "output.txt"
            submission.parent.mkdir()
            submission.write_text("Initial output")
            signature = worktree_signature(home, paths)
            with subprocess.Popen([sys.executable, "-c", "import time; time.sleep(60)"]) as process:
                wait_for_process = process.wait

                def advance(timeout):
                    if timeout == 10:
                        return wait_for_process(timeout)
                    with sqlite3.connect(database) as db:
                        index, = db.execute("SELECT COUNT(*) FROM child_sessions").fetchone()
                        add_session(db, str(index), f"/root/a/b/c/{index}")
                    if index == 13:
                        submission.write_text("Deliverable progress")
                        self.assertTrue((home / "talos-delegation-events.json").is_file())
                    raise subprocess.TimeoutExpired(process.args, timeout)

                with patch.object(process, "wait", side_effect=advance), patch(
                    "delegation_watch.time.monotonic", side_effect=[0, 60, 540, 600, 660, 720, 1080, 1140, 1200, 1260]
                ):
                    self.assertEqual(wait(process, home, home, home, paths, signature), 124)
                self.assertIsNotNone(process.returncode)
            samples = (home / "talos-delegation.jsonl").read_text().splitlines()
            self.assertEqual(json.loads(samples[1])["secondsWithoutProgress"], 0)
            self.assertEqual(json.loads(samples[-1])["stopReason"], "recursiveDelegationWithoutProgress")
            capture = (home / "talos-delegation-events.json").read_text()
            snapshot = json.loads(capture)
            self.assertEqual(snapshot["activeTurns"], [
                {"path": "/root/a/b/c/0", "turnId": "child", "state": "running", "lastEventSeq": 5},
            ])
            self.assertEqual(snapshot["observedTurnMetrics"], [{
                "path": "/root/a/b/c/0", "turnId": "child", "eventSeq": 5, "modelRounds": 1,
                "usage": usage,
            }])
            self.assertEqual(snapshot["childUsage"], [{
                "path": "/root/a/b/c/0", "turnId": "child", "observedCalls": 2,
                "callsWithReportedCacheRead": 2, "coveredInputTokens": 100, "observedCacheReadTokens": 0,
                "reportedInputTokens": 100, "reportedCacheReadTokens": 0,
                "observedRequests": 1, "callsWithCompleteUsage": 1,
                "observedUsage": usage, "reportedUsage": usage,
            }])
            self.assertEqual(snapshot["events"], [
                ["/root/a/b/c/0", "child", 1, 1, "messageBlockCompleted", "toolCall", "spawn_agent", "spawn-1", None, None, 1, None, None],
                ["/root/a/b/c/0", "child", 2, 1, "messageBlockCompleted", "toolResult", None, "spawn-1", 0, None, 2, 12, 3],
                ["/root/a/b/c/0", "child", 3, 1, "messageCompleted", None, None, None, None, None, 3, None, None],
                ["/root/a/b/c/0", "child", None, 1, "warning", None, None, None, None, "runCleanupUnconfirmed", 4, None, None],
            ])
            self.assertNotIn("Excluded from diagnostics", capture)
            self.assertNotIn("Excluded private warning details", capture)
