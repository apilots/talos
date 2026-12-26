import json
import sqlite3
import socket
from contextlib import chdir
from disposition import apply_review, review_template
import tempfile
import unittest
from contextlib import closing
from pathlib import Path

from ruamel.yaml import YAML

from configuration import NEW, convert
from offline import DATABASES, LEDGER, VERSION, inventory, locked, prepare, switch


class OfflineTests(unittest.TestCase):
    def setUp(self):
        temp = tempfile.TemporaryDirectory()
        self.addCleanup(temp.cleanup)
        self.root = Path(temp.name).resolve()
        self.home = self.root / "home"
        for directory in ("conf", "upgrades", "data/worker"):
            (self.home / directory).mkdir(parents=True)
        self.credential = self.home / "conf/host.credential"
        self.credential.write_text("synthetic")
        self.credential.chmod(0o600)
        self.config = self.home / "conf/talos.yaml"
        self.yaml = YAML(typ="safe", pure=True)

    def configure(self, url):
        doc = {
            "cloud": {
                "agent_base_url": url,
                "agent_trusted_ca_file": "/private/ca.pem",
            },
            "agent_node": {
                "runner": {
                    "control_plane_endpoint": url,
                    "node_id": "test",
                    "credential_file": str(self.credential),
                    "transport": "outbound",
                }
            },
            "talos": {"worker": {}, "server": {"runtime": {}}},
            "channels": {},
            "llm": {"model": "on", "api_key": "synthetic"},
        }
        self.yaml.dump(doc, self.config)

    def test_synthetic_read_only_review(self):
        report = {
            "pending": ["session:example"],
            "sessions": {
                "example": {
                    "reasons": ["counters without message bodies"],
                    "outcome": "read_only",
                    "owner": "test",
                    "provider": "kernel",
                    "product_events": 0,
                    "history_events": 0,
                    "notices": 0,
                    "message_count": 2,
                }
            },
        }
        template = review_template([{"source": "synthetic"}], report, self.home)
        template["items"]["session:example"]["disposition"] = (
            "preserve-counters-read-only"
        )
        path = self.root / "fixture.json"
        path.write_text(json.dumps({**report, "review": template}))
        fresh = review_template([{"source": "synthetic"}], report, self.home)
        apply_review(fresh, report, path)
        self.assertEqual(report["pending"], [])
        self.assertEqual(report["sessions"]["example"]["outcome"], "read_only")
        self.assertEqual(report["sessions"]["example"]["message_count"], 2)

    def test_verified_archive_choices_are_individual(self):
        with closing(sqlite3.connect(self.home / "data/worker/execution.sqlite")) as db:
            db.executescript("""
                CREATE TABLE sessions(session_id, retired, active_turn_id, binding_json);
                INSERT INTO sessions VALUES ('old',1,NULL,'{"workspace":{"user_id":"owner"}}');
                CREATE TABLE agent_events(session_id);
            """)
        with closing(sqlite3.connect(self.home / "data/talos.db")) as db:
            db.executescript("""
                CREATE TABLE sessions(session_key, user_id, agent_id, project_id, execution_node_id);
                INSERT INTO sessions VALUES ('remote','owner','sys','project','peer');
                CREATE TABLE projects(project_id,user_id,execution_node_id);
                INSERT INTO projects VALUES ('project','owner','peer');
                CREATE TABLE files(file_id,owner_user_id,project_id,storage_id,object_key,storage_peer_id,status);
                INSERT INTO files VALUES ('external','owner',NULL,NULL,NULL,'peer','ready');
                CREATE TABLE file_tags(file_id);
                CREATE TABLE sync_identity(peer_id);
                INSERT INTO sync_identity VALUES ('local');
                CREATE TABLE profile_turn_usage(id INTEGER,session_id,user_id);
                INSERT INTO profile_turn_usage VALUES (3,'old','owner');
                CREATE TABLE agent_definition_observations(node_id,agent_id,system,enabled,retired,conversation_session_id);
                INSERT INTO agent_definition_observations VALUES ('embedded','unused',0,1,0,'absent');
                CREATE TABLE agent_events(session_id,payload_json);
            """)
        row = dict(
            owner="owner",
            provider="kernel",
            outcome="read_only",
            history_events=1,
            notices=0,
        )
        sessions = {
            "remote": dict(
                row,
                reasons=["remote history only; verify provider provenance"],
                source_project="project",
                project=None,
                product_events=1,
            ),
            "extra": dict(
                row,
                reasons=["additional history outside execution cursor"],
                projected_events=2,
                product_events=3,
            ),
            "large": dict(
                row,
                reasons=["turn exceeds native history limit"],
                held_turns={"full": 30},
                archived_events=30,
                product_events=31,
            ),
        }
        pending = [
            "usage:3",
            "file:external",
            "project-location:project",
            "agent:unused",
            *("session:" + key for key in sessions),
        ]
        report = dict(
            pending=pending,
            sessions=sessions,
            files={"external": "unverified storage"},
            file_owners={"external": "owner"},
        )
        items = review_template([], report, self.home)["items"]
        self.assertEqual(set(items), set(pending))
        self.assertEqual(items["session:large"]["required"], "archive-entire-turn:full")
        self.assertEqual({v["disposition"] for v in items.values()}, {""})

    def test_private_origin_registration_and_tls_survive(self):
        origin = "https://agent.talos.love:9210"
        self.configure(origin)
        self.assertEqual(convert(self.home, self.home), [])
        config = self.yaml.load(self.config)
        self.assertEqual(
            config["connections"],
            {
                "base_url": origin,
                "trusted_ca_file": "/private/ca.pem",
                "registration": {
                    "issuer": origin,
                    "node_id": "test",
                    "credential_file": str(self.credential),
                },
            },
        )
        self.assertEqual(config["llm"]["model"], "on")
        self.assertEqual(self.credential.stat().st_mode & 0o777, 0o600)

    def test_restore_activate_and_rollback(self):
        self.configure("https://AGENT.talos.love:443/")
        for name in ("clients.lock", ".lock"):
            (self.home / "upgrades" / name).touch()
        (self.home / LEDGER).write_text(
            json.dumps({"schema_version": 1, "product_version": "0.1.23", "tasks": {}})
        )
        service = self.home / "data/talos-connections.db"
        service.write_text("independent")
        original = service.stat()
        ipc = self.home / "browser/ipc" / ("a" * 32)
        ipc.mkdir(parents=True)
        with chdir(ipc), socket.socket(socket.AF_UNIX) as listener:
            listener.bind("mcp.sock")
        (ipc / "retained").write_text("metadata")
        extra = self.root / "workspace"
        extra.mkdir()
        (extra / "example").write_text("retained")
        for name in DATABASES:
            with closing(sqlite3.connect(self.home / name)) as db:
                db.execute("PRAGMA journal_mode=WAL")
                db.execute("CREATE TABLE sample (value INTEGER)")
                db.execute("INSERT INTO sample VALUES (1)")
                db.commit()
        # Freeze a committed, uncheckpointed database as it would appear after a crash.
        with closing(sqlite3.connect(self.root / "live.db")) as live:
            live.execute("PRAGMA journal_mode=WAL")
            live.execute("CREATE TABLE sample (value INTEGER)")
            live.execute("INSERT INTO sample VALUES (7)")
            live.commit()
            for suffix in ("", "-wal"):
                (self.home / (DATABASES[0] + suffix)).write_bytes(
                    (self.root / ("live.db" + suffix)).read_bytes()
                )
        run = self.root / "private"
        run.mkdir(mode=0o700)
        before = inventory(self.home)

        def imported(source, stage):
            with closing(sqlite3.connect(stage / DATABASES[0])) as db:
                db.execute("CREATE TABLE combined (value INTEGER)")
                for path in DATABASES:
                    with closing(sqlite3.connect(source / path)) as src:
                        db.executemany(
                            "INSERT INTO combined VALUES (?)",
                            src.execute("SELECT * FROM sample"),
                        )
                db.commit()
            return {"sessions": {}, "pending": [], "counts": {}}

        with locked(self.home):
            report = prepare(self.home, run, [extra], None, True, imported)
            self.assertEqual(report["pending"], [])
            self.assertEqual(inventory(self.home), before)
            self.assertEqual(service.stat().st_ctime_ns, original.st_ctime_ns)
            self.assertEqual(service.stat().st_nlink, original.st_nlink)
            switch(self.home, run, False)
        self.assertEqual(service.read_text(), "independent")
        self.assertEqual((ipc / "retained").read_text(), "metadata")
        service.write_text("new-service-state")
        self.assertEqual((run / "backup-1/example").read_text(), "retained")
        self.assertEqual(
            self.yaml.load(self.config)["connections"],
            {
                "base_url": NEW,
                "trusted_ca_file": "/private/ca.pem",
                "registration": None,
            },
        )
        self.assertEqual(
            json.loads((self.home / LEDGER).read_text())["product_version"], VERSION
        )
        with closing(sqlite3.connect(self.home / DATABASES[0])) as db:
            self.assertEqual(
                db.execute("SELECT SUM(value) FROM combined").fetchone(), (8,)
            )
        with locked(self.home):
            switch(self.home, run, True)
        self.assertEqual(
            (run / "stage/data/talos-connections.db").read_text(), "new-service-state"
        )
        self.assertEqual(service.stat().st_ino, original.st_ino)
        self.assertEqual(inventory(self.home), before)


if __name__ == "__main__":
    unittest.main()
