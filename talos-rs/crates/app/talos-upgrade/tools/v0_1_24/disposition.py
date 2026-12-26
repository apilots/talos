"""Per-item review of verified read-only or offline records."""

import hashlib
import json
import sqlite3
from contextlib import closing


def digest(value):
    return hashlib.sha256(json.dumps(value, sort_keys=True).encode()).hexdigest()


ABANDON_BODY = "abandon-missing-remote-attachment-body"


def archive_action(db, report, kind, key):
    if kind == "usage" and key.isdecimal():
        if db.execute(
            """SELECT 1 FROM profile_turn_usage u WHERE u.id=? AND length(trim(u.user_id))>0
            AND NOT EXISTS (SELECT 1 FROM main.sessions WHERE session_key=u.session_id)
            AND NOT EXISTS (SELECT 1 FROM worker.sessions x WHERE x.session_id=u.session_id AND
              (x.retired IS NOT 1 OR x.active_turn_id IS NOT NULL OR
               json_extract(x.binding_json,'$.workspace.user_id') IS NOT u.user_id))""",
            (key,),
        ).fetchone():
            return "archive-unmatched-usage"
    elif kind == "agent":
        if db.execute(
            """SELECT 1 FROM agent_definition_observations a
            WHERE node_id='embedded' AND agent_id=? AND system=0 AND enabled=1 AND retired=0
            AND length(trim(conversation_session_id))>0
            AND NOT EXISTS (SELECT 1 FROM main.sessions WHERE agent_id=a.agent_id OR session_key=a.conversation_session_id)
            AND NOT EXISTS (SELECT 1 FROM worker.sessions WHERE session_id=a.conversation_session_id
                OR json_extract(binding_json,'$.agent_id')=a.agent_id)
            AND NOT EXISTS (SELECT 1 FROM agent_events WHERE session_id=a.conversation_session_id)
            AND NOT EXISTS (SELECT 1 FROM worker.agent_events WHERE session_id=a.conversation_session_id)""",
            (key,),
        ).fetchone():
            return "archive-unused-agent"
    elif kind == "file":
        if report["files"].get(key) != "unverified storage" or not key.strip():
            return
        file = db.execute(
            """SELECT owner_user_id FROM files f WHERE file_id=? AND status='ready'
            AND length(trim(owner_user_id))>0 AND storage_id IS NULL AND object_key IS NULL
            AND length(trim(storage_peer_id))>0
            AND EXISTS (SELECT 1 FROM sync_identity WHERE peer_id<>f.storage_peer_id)
            AND NOT EXISTS (SELECT 1 FROM file_tags WHERE file_id=f.file_id)
            AND (project_id IS NULL OR EXISTS (SELECT 1 FROM projects WHERE project_id=f.project_id AND user_id=f.owner_user_id))
            """,
            (key,),
        ).fetchone()
        if file and file[0] == report["file_owners"].get(key):
            owners = db.execute(
                """SELECT DISTINCT s.user_id FROM agent_events e
                   LEFT JOIN sessions s ON s.session_key=e.session_id
                   WHERE instr(e.payload_json,?)>0""",
                (key,),
            ).fetchall()
            if not owners:
                return "archive-remote-file-metadata"
            if owners == [file]:
                return ABANDON_BODY
    elif kind == "project-location":
        rows = db.execute(
            """SELECT s.session_key,s.user_id FROM projects p JOIN sessions s USING(project_id)
            WHERE p.project_id=? AND p.execution_node_id<>'embedded'
            AND p.user_id=s.user_id AND s.execution_node_id=p.execution_node_id
            AND (SELECT count(*) FROM sessions WHERE project_id=p.project_id)=1""",
            (key,),
        ).fetchall()
        # Each missing body keeps its own independent pending item.
        if len(rows) == 1 and all(
            "file:" + fid in report["pending"]
            and archive_action(db, report, "file", fid) == ABANDON_BODY
            for (fid,) in db.execute(
                "SELECT file_id FROM files WHERE project_id=?", (key,)
            )
        ):
            sid, owner = rows[0]
            row = report["sessions"][sid]
            if (
                row.get("source_project") == key
                and row.get("project") is None
                and row.get("owner") == owner
                and row["outcome"] == "read_only"
                and row["reasons"]
                == ["remote history only; verify provider provenance"]
            ):
                return "archive-remote-project-location"


def review_template(manifest, report, restored):
    items = {}
    for item in report["pending"]:
        kind, _, key = item.partition(":")
        if kind == "session":
            row = report["sessions"][key]
            archived = row.get("archived_events", 0)
            projected = row.get("projected_events", 0)
            if (
                row["outcome"] != "read_only"
                or not row.get("owner")
                or not row.get("provider")
                or "history_events" not in row
                or "notices" not in row
                or row["product_events"]
                != row["history_events"] + row["notices"] + projected + archived
            ):
                continue
            reasons = row["reasons"]
            if archived:
                held = row.get("held_turns", {})
                if (
                    reasons != ["turn exceeds native history limit"]
                    or len(held) != 1
                    or projected
                ):
                    continue
                turn, count = next(iter(held.items()))
                if turn and count == archived and count > 0:
                    items[item] = "archive-entire-turn:" + turn
            elif projected:
                if (
                    reasons == ["additional history outside execution cursor"]
                    and row["history_events"]
                ):
                    items[item] = "preserve-additional-history-read-only"
            elif "projected_events" not in row:
                if (
                    reasons == ["counters without message bodies"]
                    and row["message_count"] > 0
                    and not row["history_events"]
                ):
                    items[item] = "preserve-counters-read-only"
                elif (
                    reasons == ["remote history only; verify provider provenance"]
                    and row["product_events"]
                ):
                    items[item] = "verified-provider-read-only"
        elif kind in {"usage", "agent", "file", "project-location"}:
            with closing(
                sqlite3.connect(
                    (restored / "data/talos.db").as_uri() + "?mode=ro&immutable=1",
                    uri=True,
                )
            ) as db:
                db.execute(
                    "ATTACH ? AS worker",
                    (
                        (restored / "data/worker/execution.sqlite").as_uri()
                        + "?mode=ro&immutable=1",
                    ),
                )
                action = archive_action(db, report, kind, key)
                if action:
                    items[item] = action
    return {
        "manifest_sha256": digest(manifest),
        "report_sha256": digest(report),
        "items": {
            key: {"required": action, "disposition": ""}
            for key, action in items.items()
        },
    }


def apply_review(template, report, review):
    copy = json.loads(review.read_bytes())
    choices = copy.pop("review")
    if (
        digest(copy) != template["report_sha256"]
        or any(choices[k] != template[k] for k in ("manifest_sha256", "report_sha256"))
        or choices["items"].keys() != template["items"].keys()
    ):
        raise ValueError("stale review")
    accepted = {}
    for item, choice in choices["items"].items():
        action = choice["disposition"]
        if action == "":
            continue
        if action != template["items"][item]["required"]:
            raise ValueError("invalid disposition")
        accepted[item] = action
    report["review"] = choices
    report["pending"] = [item for item in report["pending"] if item not in accepted]
    for item in accepted:
        if item.startswith("session:"):
            row = report["sessions"][item.removeprefix("session:")]
            row["reviewed_reasons"] = row["reasons"]
            row["reasons"] = []
