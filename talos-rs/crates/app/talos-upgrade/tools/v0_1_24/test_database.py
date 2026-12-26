"""Exercise a complete native history import using a synthetic 0.1.23 projection."""

import hashlib
import json
import sqlite3
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from database import import_database
from disposition import apply_review, review_template


class NativeImportTests(unittest.TestCase):
    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        root = Path(temporary.name).resolve()
        source = self.source = root / "snapshot"
        self.stage = root / "stage"
        (source / "data/worker").mkdir(parents=True)
        with closing(sqlite3.connect(source / "data/worker/execution.sqlite")) as db:
            db.executescript("""
                CREATE TABLE sessions(session_id,retired);
                CREATE TABLE agent_events(event_offset,session_id);
                INSERT INTO sessions VALUES('retired',1);
            """)
        with closing(sqlite3.connect(source / "data/talos.db")) as db:
            db.executescript("""
                CREATE TABLE projects(id);
                CREATE TABLE files(file_id);
                CREATE TABLE worker_event_projection(session_id,history_generation,product_event_seq,worker_offset);
                CREATE TABLE worker_projection_cursors(session_id,execution_node_id,history_generation,worker_offset);
                CREATE TABLE profile_turn_usage(id,user_id,usage_kind,session_id,turn_id,last_request_id,
                    model_provider,model_id,input_tokens,output_tokens,total_tokens,reasoning_tokens,
                    cache_creation_input_tokens,cache_read_input_tokens,usage_available,finalized,usage_date,
                    timezone,completed_at_ms);
                CREATE TABLE agent_definition_observations(node_id,agent_id,system,provider_kind,
                    conversation_session_id,name,retired,created_at,observed_at);
                INSERT INTO agent_definition_observations VALUES('embedded','default',1,'kernel',NULL,'Default',0,1,2);
                CREATE TABLE sessions(id,session_key,agent_id,tree_root_session_id,user_id,workspace_id,
                    execution_node_id,project_id,history_generation,conf_json,current_directory,environment_json,
                    created_at,last_activity,usage_json,message_count,source_type,source_provider,title,pinned,
                    workspace_user_id,parent_session_id);
                INSERT INTO sessions VALUES(1,'history','default',NULL,'owner','default','embedded',NULL,0,
                    '{}',NULL,NULL,1,2,NULL,1,'cli','cli','Example',1,NULL,NULL);
                CREATE TABLE agent_events(event_seq,session_id,history_generation,turn_id,sequence,occurred_at,
                    persisted_at,payload_json);
            """)
            payload = dict(
                type="messageCompleted",
                data=dict(
                    messageId="message",
                    turnId="turn",
                    role="agent",
                    status="completed",
                    createdAt=1,
                    completedAt=2,
                    blocks=[
                        dict(
                            blockId="block",
                            status="completed",
                            startedAt=1,
                            completedAt=2,
                            content=dict(
                                type="assistantText",
                                data=dict(phase="finalAnswer", text="Hello"),
                            ),
                        )
                    ],
                ),
            )
            db.execute(
                "INSERT INTO agent_events VALUES(10,'history',0,'turn',1,2,2,?)",
                (json.dumps(payload),),
            )
            db.commit()
        self.payload = payload

    def test_read_only_history_reopens_with_native_codec(self):
        stage = self.stage
        report = import_database(self.source, stage)
        self.assertEqual(report["sessions"]["retired"]["outcome"], "retired")
        self.assertEqual(report["sessions"]["history"]["outcome"], "read_only")
        self.assertEqual(report["pending"], [])
        log = (
            stage
            / "data/history"
            / (hashlib.sha256(b"history").hexdigest() + "-0.jsonl")
        )
        self.assertEqual(json.loads(log.read_bytes())["payload"], self.payload)
        with closing(sqlite3.connect(stage / "data/talos.db")) as db:
            self.assertEqual(
                db.execute("""
                SELECT s.session_key,read_only,log_end,body_offset,body_bytes,message_id,has_title_text,persisted_at
                FROM sessions s JOIN execution_events e ON e.session_id=s.session_key
                JOIN timeline t ON e.event_offset=t.execution_event_offset""").fetchall(),
                [
                    (
                        "history",
                        1,
                        log.stat().st_size,
                        0,
                        log.stat().st_size - 1,
                        "message",
                        1,
                        2,
                    )
                ],
            )

    def test_remote_nodes_reusing_worker_offset_keep_both_histories(self):
        with closing(sqlite3.connect(self.source / "data/talos.db")) as db:
            db.executescript("""
                UPDATE sessions SET execution_node_id='remote-a' WHERE session_key='history';
                INSERT INTO sessions VALUES(2,'another','default',NULL,'owner','default','remote-b',NULL,0,
                    '{}',NULL,NULL,1,3,NULL,1,'cli','cli','Another',0,NULL,NULL);
                INSERT INTO agent_events
                    SELECT 11,'another',0,'turn',1,2,3,payload_json FROM agent_events WHERE event_seq=10;
                INSERT INTO worker_projection_cursors VALUES
                    ('history','remote-a',0,1),('another','remote-b',0,1);
                INSERT INTO worker_event_projection VALUES
                    ('history',0,10,1),('another',0,11,1);
            """)
        report = import_database(self.source, self.stage)
        for key in ("history", "another"):
            session = report["sessions"][key]
            self.assertEqual(session["outcome"], "read_only")
            self.assertEqual(session["history_events"], 1)
            self.assertEqual(
                session["reasons"], ["remote history only; verify provider provenance"]
            )
        with closing(sqlite3.connect(self.stage / "data/talos.db")) as db:
            self.assertEqual(
                db.execute("""
                    SELECT s.session_key,s.read_only,t.persisted_at,e.message_id
                    FROM sessions s JOIN execution_events e ON e.session_id=s.session_key
                    JOIN timeline t ON t.execution_event_offset=e.event_offset AND t.session_id=e.session_id
                    ORDER BY t.event_seq""").fetchall(),
                [("history", 1, 2, "message"), ("another", 1, 3, "message")],
            )

    def test_review_missing_remote_bodies_keeps_history_and_project_decision(self):
        ids = ["lost-one", "lost-two", "lost-three"]
        message = self.payload["data"]
        message["role"] = "user"
        message["blocks"][0]["content"] = dict(
            type="userContent", data=dict(type="text", text="Hello")
        )
        for fid in ids:
            message["blocks"].append(
                dict(
                    message["blocks"][0],
                    blockId=fid + "-block",
                    content=dict(
                        type="userContent", data=dict(type="file", fileId=fid)
                    ),
                )
            )
        with closing(sqlite3.connect(self.source / "data/talos.db")) as db:
            db.executescript("""
                ALTER TABLE projects ADD COLUMN project_id;
                ALTER TABLE projects ADD COLUMN user_id;
                ALTER TABLE projects ADD COLUMN execution_node_id;
                INSERT INTO projects VALUES(1,'project','owner','remote');
                UPDATE sessions SET project_id='project', execution_node_id='remote';
                ALTER TABLE files ADD COLUMN owner_user_id;
                ALTER TABLE files ADD COLUMN status;
                ALTER TABLE files ADD COLUMN project_id;
                ALTER TABLE files ADD COLUMN storage_id;
                ALTER TABLE files ADD COLUMN object_key;
                ALTER TABLE files ADD COLUMN storage_peer_id;
                CREATE TABLE file_tags(file_id);
                CREATE TABLE sync_identity(peer_id);
                INSERT INTO sync_identity VALUES('here');
            """)
            db.executemany(
                "INSERT INTO files VALUES(?,'owner','ready',?,NULL,NULL,'elsewhere')",
                [(fid, "project" if i == 0 else None) for i, fid in enumerate(ids)],
            )
            db.execute(
                "UPDATE agent_events SET payload_json=?", (json.dumps(self.payload),)
            )
            db.commit()
        report = import_database(self.source, self.stage)
        template = review_template([], report, self.source)
        review = self.source.parent / "review.json"
        choices = json.loads(json.dumps(template))
        for fid in ids:
            choices["items"]["file:" + fid]["disposition"] = (
                "abandon-missing-remote-attachment-body"
            )
        review.write_text(json.dumps(dict(report, review=choices)))
        apply_review(template, report, review)
        self.assertEqual(
            template["items"]["project-location:project"]["required"],
            "archive-remote-project-location",
        )
        self.assertCountEqual(
            report["pending"], ["project-location:project", "session:history"]
        )
        self.assertEqual(report["counts"]["files"], 0)
        log = next((self.stage / "data/history").glob("*.jsonl"))
        self.assertEqual(json.loads(log.read_bytes())["payload"], self.payload)
        with closing(sqlite3.connect(self.source / "data/talos.db")) as db:
            self.assertEqual(db.execute("SELECT count(*) FROM files").fetchone()[0], 3)
