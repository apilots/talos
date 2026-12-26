"""Join by durable projection identity. Only unprojected product events need encoding."""

import hashlib
import math
import json


class Pending(Exception):
    """Safe reason code for one unresolved source key."""


def compact(value):
    return json.dumps(value, ensure_ascii=False, separators=(",", ":"))


def append(codec, key, generation, end, batch):
    if not batch:
        return end
    codec.stdin.write((compact([key, generation, end, len(batch)]) + "\n").encode())
    codec.stdin.write(b"\n".join(batch) + b"\n")
    codec.stdin.flush()
    reply = codec.stdout.readline().strip()
    if reply == b"invalid":
        raise Pending("native event decoding")
    expected = end + sum(len(line) + 1 for line in batch)
    if int(reply) != expected:
        raise RuntimeError("TurnLog boundary mismatch")
    batch.clear()
    return expected


def fingerprint(row, body, supplement, automation):
    cursor = compact(
        dict(
            sessionId=row["session_id"],
            generation=row["generation"],
            offset=row["event_offset"],
        )
    )
    # v0.1.23 hashed the compact, ordered AgentCommittedEvent envelope, including nulls.
    encoded = (
        '{"executionPurpose":%s,"historySupplement":%s,"executionModel":%s,"cursor":%s,'
        '"event":%s,"settlement":%s,"automationInput":%s,"command":%s}'
    ) % (
        row["execution_purpose"],
        supplement,
        row["execution_model_json"],
        cursor,
        body,
        row["projection_settlement"],
        automation,
        row["command_json"],
    )
    return hashlib.sha256(encoded.encode()).hexdigest()


def normalize_results(value, entry):
    """Rewrite typed collaboration results only. Never touch tool arguments or text."""
    if isinstance(value, list):
        for item in value:
            normalize_results(item, entry)
    elif isinstance(value, dict):
        if "subagent" in value and "agentId" in value:
            if value.pop("agentId") != entry["source_agent"]:
                raise Pending("subagent provider identity")
            value["providerKind"] = entry["provider"]
            if entry["bound"]:
                value["boundAgentId"] = entry["source_agent"]
        for item in value.values():
            normalize_results(item, entry)


def normalize_message(message, entry):
    for block in message.get("blocks", []):
        content = block["content"]
        if content["type"] == "toolResult":
            for part in content["data"]["content"]:
                if part["type"] == "subagent_result":
                    normalize_results(part["result"], entry)


def normalize_payload(payload, entry):
    data = payload.get("data", {})
    if payload["type"] in ("messageBlockCompleted", "messageBlockStarted"):
        normalize_message({"blocks": [data["block"]]}, entry)
    elif payload["type"] == "messageStarted":
        normalize_message(data["message"], entry)
    elif payload["type"] in ("messageCompleted", "messageSnapshot"):
        normalize_message(data, entry)


def same_projection(a, b):
    # Legacy serde_json re-parsed these f64 fields before hashing the projection.
    if a == b:
        return True
    if isinstance(a, list) and isinstance(b, list) and len(a) == len(b):
        return all(same_projection(x, y) for x, y in zip(a, b))
    if isinstance(a, dict) and isinstance(b, dict) and a.keys() == b.keys():
        return all(
            same_projection(a[k], b[k])
            or (
                k in ("executionDurationMs", "queueDurationMs")
                and isinstance(a[k], float)
                and isinstance(b[k], float)
                and math.isclose(a[k], b[k], rel_tol=1e-15)
            )
            for k in a
        )
    return False


def import_execution(db, source, codec, worker, entry):
    key, gen = worker["session_id"], worker["generation"]
    # The legacy projection has no node column. Its Session and generation cursor
    # must both identify this embedded journal before interpreting worker offsets.
    cursor = db.execute(
        """SELECT c.worker_offset FROM prod.worker_projection_cursors c
           JOIN prod.sessions s ON s.session_key=c.session_id
             AND s.history_generation=c.history_generation AND s.execution_node_id=c.execution_node_id
           WHERE c.session_id=? AND c.history_generation=? AND c.execution_node_id='embedded'""",
        (key, gen),
    ).fetchone()
    if not cursor:
        raise Pending("execution cursor")
    name = hashlib.sha256(key.encode()).hexdigest() + f"-{gen}.jsonl"
    path = source / "data/worker/execution.sqlite.history" / name
    if not path.is_file() or path.is_symlink():
        raise Pending("missing execution log")
    batch = []
    end = offset = mismatches = pos = 0
    projections = []
    ranges = []
    origins = {}
    for (admission,) in db.execute(
        "SELECT request_json FROM worker.turn_admissions WHERE session_id=? AND generation=?",
        (key, gen),
    ):
        params = json.loads(admission).get("params", {})
        if params.get("automation_origin"):
            message = params["input"]["messageId"]
            origins[message] = compact(
                dict(messageId=message, origin=params["automation_origin"])
            )
    with path.open("rb") as stream:
        for row in db.execute(
            """
            SELECT e.*, w.event_fingerprint, w.execution_purpose, w.execution_model_json, w.command_json,
                   w.settlement_json projection_settlement, w.settlement_applied_at, p.automation_origin_json,p.automation_input_message_id,
                   p.payload_json,p.occurred_at,p.event_seq,p.persisted_at
            FROM worker.agent_events e
            LEFT JOIN prod.worker_event_projection w ON w.session_id=e.session_id
              AND w.history_generation=e.generation AND w.worker_offset=e.event_offset
            LEFT JOIN prod.agent_events p ON p.event_seq=w.product_event_seq AND p.session_id=e.session_id
              AND p.history_generation=e.generation AND p.turn_id=e.turn_id AND p.sequence=e.sequence
            WHERE e.session_id=? AND e.generation=? ORDER BY e.event_offset""",
            (key, gen),
        ):
            if not row["event_seq"] or stream.tell() != row["body_offset"]:
                raise Pending("unmapped execution event or non-event log range")
            line = stream.readline()
            if not line.endswith(b"\n") or len(line) != row["body_bytes"] + 1:
                raise Pending("journal range")
            body = line[:-1].decode()
            event = json.loads(body)
            if (
                event["identity"] != dict(sessionId=key, turnId=row["turn_id"])
                or event["sequence"] != row["sequence"]
                or event["occurredAt"] != row["occurred_at"]
                or not same_projection(
                    event["payload"], json.loads(row["payload_json"])
                )
            ):
                raise Pending("product and execution event disagree")
            settled = row["settlement_json"] is not None
            if (
                settled != (row["settlement_applied_at"] is not None)
                or row["automation_pending"]
                or json.loads(row["projection_settlement"])
                != json.loads(row["settlement_json"] or "null")
            ):
                raise Pending("unsettled execution")
            supplement = row["capture_json"] or "null"
            projection = (
                body.split(',"payload":', 1)[0]
                + ',"payload":'
                + row["payload_json"]
                + "}"
            )
            if (
                fingerprint(
                    row,
                    projection,
                    supplement,
                    origins.get(row["message_id"], "null")
                    if row["event_kind"] == "messageCompleted"
                    else "null",
                )
                != row["event_fingerprint"]
            ):
                mismatches += 1
            offset = row["event_offset"]
            record = line[:-1]
            if '"subagent_result"' in body:
                normalize_payload(event["payload"], entry)
                record = compact(event).encode()
            if pos != row["body_offset"] or len(record) != row["body_bytes"]:
                ranges.append((pos, len(record), offset))
            pos += len(record) + 1
            batch.append(record)
            projections.append((row["event_seq"], offset))
            if len(batch) >= 1024:
                end = append(codec, key, gen, end, batch)
        end = append(codec, key, gen, end, batch)
        stream_end = stream.tell()
    if mismatches:
        entry["fingerprint_conflicts"] = mismatches
        raise Pending("projection fingerprint")
    if cursor[0] != offset or stream_end != worker["log_end"]:
        raise Pending("execution cursor")
    db.execute(
        """INSERT INTO execution_events SELECT e.*,e.settlement_json IS NOT NULL,0
                  FROM worker.agent_events e WHERE session_id=? AND generation=? ORDER BY event_offset""",
        (key, gen),
    )
    db.executemany(
        "UPDATE execution_events SET body_offset=?,body_bytes=? WHERE event_offset=?",
        ranges,
    )
    db.execute(
        """INSERT INTO agent_event_tools SELECT t.* FROM worker.agent_events e JOIN worker.agent_event_tools t
                  ON t.event_offset=e.event_offset WHERE e.session_id=? AND e.generation=?""",
        (key, gen),
    )
    db.execute(
        "UPDATE sessions SET log_end=?,memory_processed_until=?,delivered_offset=? WHERE session_key=?",
        (end, worker["memory_processed_until"], offset, key),
    )
    # Keep these mappings inside the same Session savepoint as the indexed events.
    db.executemany("INSERT INTO projected VALUES(?,?)", projections)
    entry["projected_events"] = len(projections)


def index(payload):
    kind = payload["type"]
    data = payload.get("data")
    if kind == "messageStarted":
        return kind, data["message"]["messageId"], None, 0
    if kind == "messageCompleted":
        title = any(
            b["content"]["type"] == "assistantText"
            or (
                b["content"]["type"] == "userContent"
                and b["content"]["data"]["type"] == "text"
            )
            for b in data["blocks"]
        )
        return kind, data["messageId"], data["role"], int(title)
    if (
        kind == "messageBlockCompleted"
        and data["block"]["content"]["type"] == "toolCall"
    ):
        return kind, None, None, 0
    return kind if kind in ("metricsUpdated", "turnCompleted") else None, None, None, 0


def import_history(db, codec, key, generation, entry):
    batch = []
    count = notices = 0
    # A context read cannot accept a message larger than MAX_EXECUTION_EVENT_BYTES.
    # Hold the entire original Turn for a private decision, including its deltas.
    held = {
        row[0]: 0
        for row in db.execute(
            """
        SELECT DISTINCT p.turn_id FROM prod.agent_events p LEFT JOIN projected m ON m.product_seq=p.event_seq
        WHERE p.session_id=? AND p.history_generation=? AND m.product_seq IS NULL
        AND length(cast(p.payload_json AS blob)) > 2096128""",
            (key, generation),
        )
    }
    end = pos = db.execute(
        "SELECT log_end FROM sessions WHERE session_key=?", (key,)
    ).fetchone()[0]
    for row in db.execute(
        """
        SELECT p.* FROM prod.agent_events p LEFT JOIN projected m ON m.product_seq=p.event_seq
        WHERE p.session_id=? AND p.history_generation=? AND m.product_seq IS NULL ORDER BY p.event_seq""",
        (key, generation),
    ):
        turn = row["turn_id"]
        if turn in held:
            held[turn] += 1
            continue
        if not turn:
            raise Pending("missing turn identity")
        identity = dict(sessionId=key, turnId=turn)
        payload = json.loads(row["payload_json"])
        if row["sequence"] is None:
            notice = compact(
                dict(identity=identity, occurredAt=row["occurred_at"], notice=payload)
            )
            db.execute(
                "INSERT INTO timeline(event_seq,session_id,generation,turn_id,notice_json,persisted_at) "
                "VALUES(?,?,?,?,?,?)",
                (-row["event_seq"], key, generation, turn, notice, row["persisted_at"]),
            )
            notices += 1
            continue
        normalize_payload(payload, entry)
        body = compact(
            dict(
                identity=identity,
                sequence=row["sequence"],
                occurredAt=row["occurred_at"],
                payload=payload,
            )
        ).encode()
        event = db.execute(
            """INSERT INTO execution_events(session_id,generation,turn_id,sequence,
            body_offset,body_bytes,event_kind,message_id,message_role,has_title_text)
            VALUES(?,?,?,?,?,?,?,?,?,?)""",
            (key, generation, turn, row["sequence"], pos, len(body), *index(payload)),
        )
        db.execute(
            "INSERT INTO projected VALUES(?,?)", (row["event_seq"], event.lastrowid)
        )
        if payload["type"] == "messageCompleted":
            for block in payload["data"]["blocks"]:
                content = block["content"]
                data = content["data"]
                result = content["type"] == "toolResult" and not data["isError"]
                if content["type"] == "toolCall" or result:
                    db.execute(
                        "INSERT INTO agent_event_tools VALUES(?,?,?,?) ON CONFLICT DO NOTHING",
                        (
                            event.lastrowid,
                            data["callId"],
                            result,
                            data["toolName"] if result else None,
                        ),
                    )
        count += 1
        pos += len(body) + 1
        batch.append(body)
        if len(batch) >= 1024:
            end = append(codec, key, generation, end, batch)
    end = append(codec, key, generation, end, batch)
    db.execute("UPDATE sessions SET log_end=? WHERE session_key=?", (end, key))
    entry.update(
        history_events=count,
        notices=notices,
        archived_events=sum(held.values()),
        held_turns=held,
    )
    if held:
        entry["reasons"].append("turn exceeds native history limit")
    if count and entry.get("projected_events"):
        entry["reasons"].append("additional history outside execution cursor")
    if not count and not entry.get("projected_events") and entry["message_count"]:
        entry["reasons"].append("counters without message bodies")
