"""Record collaboration progress during an opt-in Talos Bench trial."""

from collections import deque
import hashlib
import json
from pathlib import Path
import sqlite3
import subprocess
import time


SAMPLE_SECONDS = 30
NO_PROGRESS_SECONDS = 12 * 60
GROWTH_SECONDS = 3 * 60


def worktree_signature(workspace, paths):
    if not paths and not (workspace / ".git").exists():
        return None
    if paths:
        files = []
        for path in paths:
            target = workspace / path
            files.append(target)
            if target.is_dir():
                files.extend(sorted(target.rglob("*")))
    else:
        result = subprocess.run(["git", "--no-optional-locks", "-C", workspace, "status", "--porcelain", "--no-renames",
                                 "--untracked-files=all", "-z"], capture_output=True, check=True)
        records = result.stdout.decode(errors="surrogateescape").split("\0")
        files = [workspace / record[3:] for record in sorted(filter(None, records))]
    stamps = []
    for path in files:
        try:
            stat = path.stat()
        except FileNotFoundError:
            stamps.append((path, None))
        else:
            stamps.append((path, (stat.st_size, stat.st_mtime_ns)))
    return stamps


def collaboration_snapshot(database):
    try:
        with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True, timeout=1) as db:
            if not db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'execution_events'").fetchone():
                return None
            db.execute("BEGIN")
            sessions = [row[0] for row in db.execute("SELECT agent_path FROM child_sessions")]
            turns = dict(db.execute("""
                SELECT CASE WHEN e.event_kind = 'turnCompleted' THEN 'turnCompleted' ELSE 'turnFailed' END,
                       COUNT(*)
                FROM execution_events e JOIN sessions s ON s.session_key = e.session_id AND s.generation = e.generation
                JOIN child_sessions c USING(session_id)
                WHERE s.retired = 0 AND json_extract(e.settlement_json, '$.type') = 'finished'
                GROUP BY 1
            """))
    except sqlite3.OperationalError as error:
        if error.sqlite_errorcode in (sqlite3.SQLITE_CANTOPEN, sqlite3.SQLITE_BUSY):
            return None  # Talos creates and migrates the database after process startup.
        raise
    return {"childSessions": len(sessions), "maxDepth": max((path.count("/") - 1 for path in sessions), default=0),
            "childTurns": turns}


def should_stop(sample):
    return (sample["secondsWithoutProgress"] >= NO_PROGRESS_SECONDS
            and sample["childSessions"] >= 12 and sample["maxDepth"] >= 4 and sample["recentChildGrowth"] >= 3)


def event_row(path, turn, sequence, occurred, payload, event_seq):
    event_type = payload["type"]
    data = payload.get("data", {})
    block = data.get("block", {}).get("content", {})
    block_type = block.get("type")
    if event_type not in ("turnStarted", "messageCompleted", "turnCompleted", "turnFailed", "waitingForInput"):
        if event_type != "messageBlockCompleted" or block_type not in ("toolCall", "toolResult"):
            return None
    tool = block.get("data", {})
    metrics = tool.get("metrics") or {}
    return [path, turn, sequence, occurred, event_type, block_type, tool.get("name"),
            tool.get("callId"), int(tool["isError"]) if "isError" in tool else None,
            data.get("error", {}).get("code"), event_seq,
            metrics.get("executionDurationMs"), metrics.get("queueDurationMs")]


def capture_events(database, destination, *, final=False):
    with sqlite3.connect(f"{database.as_uri()}?mode=ro", uri=True, timeout=1) as db:
        if not db.execute("SELECT 1 FROM sqlite_schema WHERE name = 'execution_events'").fetchone():
            return
        db.execute("BEGIN")
        events = []
        latest_metrics = {}
        rows = db.execute("""
            SELECT c.agent_path, e.session_id, e.generation, e.turn_id, e.sequence,
                   e.body_offset, e.body_bytes, t.event_seq
            FROM execution_events e JOIN sessions s ON s.session_key = e.session_id AND s.generation = e.generation
            JOIN timeline t ON t.worker_offset = e.event_offset
            LEFT JOIN child_sessions c USING(session_id)
            WHERE s.retired = 0 ORDER BY t.event_seq
        """)
        for path, session, generation, turn, sequence, offset, size, event_seq in rows:
            digest = hashlib.sha256(session.encode()).hexdigest()
            log_path = database.parent / "history" / f"{digest}-{generation}.jsonl"
            with log_path.open("rb") as log:
                log.seek(offset)
                event = json.loads(log.read(size))
            if event["identity"] != {"sessionId": session, "turnId": turn} or event["sequence"] != sequence:
                raise ValueError("Worker event identity differs from its committed index")
            payload = event["payload"]
            row = event_row(path, turn, sequence, event["occurredAt"], payload, event_seq)
            if row is not None:
                events.append(row)
            if payload["type"] == "metricsUpdated":
                data = payload["data"]
                latest_metrics[(session, turn)] = {"path": path, "turnId": turn, "eventSeq": event_seq,
                                                 "modelRounds": data.get("modelRounds"), "usage": data.get("usage")}
        for path, turn, event_seq, body in db.execute("""
            SELECT c.agent_path, t.turn_id, t.event_seq, t.notice_json
            FROM timeline t JOIN sessions s ON s.session_key = t.session_id AND s.generation = t.generation
            LEFT JOIN child_sessions c USING(session_id)
            WHERE s.retired = 0 AND t.notice_json IS NOT NULL ORDER BY t.event_seq
        """):
            notice = json.loads(body)
            warning = notice["notice"]
            if warning["level"] == "warning":
                events.append([path, turn, None, notice["occurredAt"], "warning", None, None, None, None,
                               warning["content"].get("data", {}).get("code"), event_seq, None, None])
        events.sort(key=lambda row: row[10])
        active = [
            {"path": path, "turnId": turn, "state": state, "lastEventSeq": last_event}
            for path, turn, state, last_event in db.execute("""
                SELECT c.agent_path, s.active_turn_id,
                       CASE WHEN p.cancellation_requested THEN 'cancelling'
                            WHEN json_extract(e.settlement_json, '$.type') = 'waitingForInput'
                            THEN 'waiting_for_input' ELSE 'running' END, t.event_seq
                FROM sessions s JOIN execution_events e ON e.session_id = s.session_key AND e.generation = s.generation
                JOIN timeline t ON t.worker_offset = e.event_offset
                LEFT JOIN child_sessions c ON c.session_id = s.session_key
                LEFT JOIN turn_checkpoints p ON p.session_id=s.session_key AND p.generation=s.generation
                                           AND p.turn_id=s.active_turn_id
                WHERE s.retired=0 AND e.turn_id=s.active_turn_id AND e.event_offset=(
                    SELECT MAX(last.event_offset) FROM execution_events last
                    WHERE last.session_id=s.session_key AND last.generation=s.generation AND last.turn_id=s.active_turn_id)
                ORDER BY t.event_seq
            """)
        ]
        observed_metrics = sorted(latest_metrics.values(), key=lambda row: row["eventSeq"])
        child_usage = []
        if final:
            child_usage = [
                {"path": path, "turnId": turn, "observedCalls": calls, "callsWithReportedCacheRead": measured,
                 "coveredInputTokens": inputs, "observedCacheReadTokens": reads,
                 "reportedInputTokens": total_inputs, "reportedCacheReadTokens": total_reads,
                 "observedRequests": requests, "callsWithCompleteUsage": complete,
                 "observedUsage": json.loads(observed), "reportedUsage": json.loads(reported)}
                for (path, turn, calls, measured, inputs, reads, total_inputs, total_reads,
                     requests, complete, observed, reported) in db.execute("""
                    WITH calls AS (
                        SELECT child.agent_path, e.session_id, e.turn_id, e.event_offset AS event_seq, r.key AS request_index,
                               json_extract(c.value, '$.metrics.usage.input_tokens') AS inputs,
                               json_extract(c.value, '$.metrics.usage.output_tokens') AS outputs,
                               json_extract(c.value, '$.metrics.usage.cache_read_input_tokens') AS cached,
                               json_extract(c.value, '$.metrics.usage.cache_creation_input_tokens') AS written
                        FROM execution_events e JOIN sessions s ON s.session_key = e.session_id AND s.generation = e.generation
                        JOIN child_sessions child USING(session_id),
                             json_each(e.capture_json, '$.requests') AS r,
                             json_each(r.value, '$.request.callRecords') AS c
                        WHERE s.retired = 0
                    )
                    SELECT agent_path, calls.turn_id, COUNT(*), COUNT(cached),
                           SUM(CASE WHEN cached IS NOT NULL THEN inputs END), SUM(cached),
                           p.input_tokens, p.cache_read_input_tokens,
                           COUNT(DISTINCT event_seq || ':' || request_index),
                           COUNT(CASE WHEN outputs >= 0 AND cached >= 0 AND written >= 0
                                           AND cached + written <= inputs THEN 1 END),
                           json_object('input_tokens', SUM(inputs), 'output_tokens', SUM(outputs),
                                       'cache_read_input_tokens', SUM(cached),
                                       'cache_creation_input_tokens', SUM(written)),
                           json_object('input_tokens', p.input_tokens, 'output_tokens', p.output_tokens,
                                       'cache_read_input_tokens', p.cache_read_input_tokens,
                                       'cache_creation_input_tokens', p.cache_creation_input_tokens)
                    FROM calls LEFT JOIN turn_usage p ON p.session_id = calls.session_id
                        AND p.turn_id = calls.turn_id AND p.usage_kind = 'turn' AND p.finalized = 1
                        AND p.usage_available = 1
                    GROUP BY calls.session_id, calls.turn_id
                    ORDER BY agent_path, calls.turn_id
                """)
            ]
    snapshot = {
        "fields": ["path", "turnId", "sequence", "occurredAt", "event", "block", "tool",
                   "callId", "toolError", "errorCode", "eventSeq", "toolExecutionMs", "toolQueueMs"],
        "events": events,
        "activeTurns": active,
        "observedTurnMetrics": observed_metrics,
    }
    if final:
        snapshot["childUsage"] = child_usage
    temporary = destination.with_suffix(".tmp")
    temporary.write_text(json.dumps(snapshot, separators=(",", ":")) + "\n")
    temporary.replace(destination)


def record_events(database, destination, evidence, *, final=False):
    if database.is_file():
        try:
            capture_events(database, destination, final=final)
        except sqlite3.OperationalError as error:
            evidence.write(json.dumps({"captureError": error.sqlite_errorname}) + "\n")
        except (ValueError, KeyError):
            evidence.write(json.dumps({"captureError": "invalidWorkerEvent"}) + "\n")
        except OSError as error:
            evidence.write(json.dumps({"captureError": error.errno}) + "\n")


def wait(process, home, logs, workspace, paths, signature):
    database = Path(home) / "data/talos.db"
    last_progress = started = time.monotonic()
    history = deque()
    completed = 0
    events = logs / "talos-delegation-events.json"
    with (logs / "talos-delegation.jsonl").open("w", buffering=1) as evidence:
        while True:
            try:
                exit_code = process.wait(timeout=SAMPLE_SECONDS)
            except subprocess.TimeoutExpired:
                pass
            else:
                record_events(database, events, evidence, final=True)
                return exit_code
            now = time.monotonic()
            snapshot = collaboration_snapshot(database)
            current = worktree_signature(workspace, paths)
            completed_now = snapshot["childTurns"].get("turnCompleted", 0) if snapshot is not None else completed
            if current != signature or completed_now > completed:
                last_progress = now
                signature = current
            if snapshot is None:
                continue
            completed = completed_now
            history.append((now, snapshot["childSessions"]))
            while len(history) > 1 and history[1][0] <= now - GROWTH_SECONDS:
                history.popleft()
            growth = snapshot["childSessions"] - history[0][1]
            sample = {**snapshot, "elapsedSeconds": round(now - started, 1),
                      "secondsWithoutProgress": round(now - last_progress, 1), "recentChildGrowth": growth}
            stop = signature is not None and should_stop(sample) and process.poll() is None
            if stop:
                sample["stopReason"] = "recursiveDelegationWithoutProgress"
            evidence.write(json.dumps(sample) + "\n")
            record_events(database, events, evidence)
            if stop:
                process.terminate()
                try:
                    process.wait(timeout=10)
                except subprocess.TimeoutExpired:
                    process.kill()
                    process.wait()
                record_events(database, events, evidence, final=True)
                return 124
