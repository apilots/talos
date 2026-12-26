"""Single-release conversion from verified, closed SQLite backups into a fresh stage."""

import hashlib
import json
import sqlite3
import subprocess
from contextlib import closing
from pathlib import Path

from journal import import_execution, import_history, Pending

CODEC = Path(__file__).resolve().parents[5] / "target/debug/examples/upgrade-store"


def insert(db, table, fields):
    db.execute(
        f"INSERT INTO {table} ({','.join(fields)}) VALUES ({','.join('?' * len(fields))})",
        tuple(fields.values()),
    )


def pick(row, columns):
    return {name: row[name] for name in columns.split()}


def require(condition, reason):
    if not condition:
        raise Pending(reason)


def checksum(path):
    with path.open("rb") as content:
        return hashlib.file_digest(content, "sha256").hexdigest()


def resources(db, source, stage, result):
    pending = result["pending"]
    result.update(projects={}, agents={}, file_owners={})
    for project in db.execute("SELECT * FROM prod.projects ORDER BY id"):
        remote = project["execution_node_id"] != "embedded"
        result["projects"][project["project_id"]] = dict(
            owner=project["user_id"], remote=remote
        )
        if remote:
            pending.append("project-location:" + project["project_id"])
            continue
        try:
            insert(
                db,
                "projects",
                pick(
                    project,
                    "id project_id user_id name directory created_at updated_at",
                ),
            )
        except sqlite3.IntegrityError:
            pending.append("project-conflict:" + project["project_id"])

    files = result["files"] = {}
    for row in db.execute("SELECT * FROM prod.files ORDER BY file_id"):
        fid = row["file_id"]
        result["file_owners"][fid] = row["owner_user_id"]
        key = row["object_key"]
        try:
            require(
                row["storage_id"] == "local"
                and key
                and row["status"] == "ready"
                and row["owner_user_id"],
                "unverified storage",
            )
            if row["project_id"]:
                require(
                    db.execute(
                        "SELECT 1 FROM projects WHERE project_id=? AND user_id=?",
                        (row["project_id"], row["owner_user_id"]),
                    ).fetchone(),
                    "file owner",
                )
            for home in (source, stage):
                base = home / "data/files"
                path = base / key
                require(
                    path.resolve().is_relative_to(base.resolve())
                    and path.resolve() == path
                    and path.is_file()
                    and path.stat().st_size == row["size_bytes"],
                    "file content",
                )
            digest = checksum(source / "data/files" / key)
            require(digest == checksum(path), "file hash")
            insert(
                db,
                "files",
                pick(
                    row,
                    "file_id owner_user_id project_id storage_id object_key "
                    "original_filename mime_type size_bytes status metadata_json created_at updated_at",
                ),
            )
            db.execute(
                "INSERT INTO file_tags SELECT * FROM prod.file_tags WHERE file_id=?",
                (fid,),
            )
            files[fid] = digest
        except Pending as error:
            files[fid] = str(error)
            pending.append("file:" + fid)


def provider_identity(target, agent, bound):
    require(target.pop("agent_id") == agent["agent_id"], "agent identity")
    target["provider_kind"] = agent["provider_kind"]
    if bound:
        target["bound_agent_id"] = agent["agent_id"]
    else:
        target.pop("definition", None)


def context(session, agent, bound, target):
    workspace = target["workspace"]
    require(
        target["session_id"] == session["session_key"]
        and workspace["workspace_id"] == session["workspace_id"]
        and workspace["user_id"]
        == (session["workspace_user_id"] or session["user_id"]),
        "execution workspace identity",
    )
    definition = target.get("definition")
    if definition:
        require(
            definition["providerKind"] == agent["provider_kind"]
            and definition["agentId"] == agent["agent_id"]
            and bool(definition["system"]) == bool(agent["system"]),
            "agent definition",
        )
    provider_identity(target, agent, bound)
    return target


def metadata(db, session, worker, entry):
    key = session["session_key"]
    root = session["tree_root_session_id"] or key
    agent = db.execute(
        "SELECT * FROM prod.agent_definition_observations "
        "WHERE node_id='embedded' AND agent_id=?",
        (session["agent_id"],),
    ).fetchone()
    require(
        agent and session["user_id"].strip() and session["workspace_id"].strip(),
        "owner or provider",
    )
    bound = not agent["system"]
    require(
        not bound or agent["conversation_session_id"] == root, "dedicated agent binding"
    )
    remote = session["execution_node_id"] != "embedded"
    if remote:
        require(not worker and not bound, "remote execution binding")
        entry["reasons"].append("remote history only; verify provider provenance")
    if session["project_id"]:
        require(
            db.execute(
                "SELECT 1 FROM prod.projects WHERE project_id=? AND user_id=? AND execution_node_id=?",
                (
                    session["project_id"],
                    session["user_id"],
                    session["execution_node_id"],
                ),
            ).fetchone(),
            "project owner",
        )
        if not remote:
            require(
                db.execute(
                    "SELECT 1 FROM projects WHERE project_id=?",
                    (session["project_id"],),
                ).fetchone(),
                "project unavailable",
            )
    generation = session["history_generation"]
    binding = None
    if worker:
        require(
            not worker["retired"]
            and worker["generation"] == generation
            and worker["active_turn_id"] is None,
            "execution generation or active turn",
        )
        binding = context(session, agent, bound, json.loads(worker["binding_json"]))
        if bound:
            require(
                binding.get("definition", {}).get("conversationSessionId") == root,
                "dedicated definition",
            )
    conf = json.loads(session["conf_json"] or "{}")
    settings = dict(
        model_selection=conf.get("modelSelection"),
        permission_mode=conf.get("userPermissionMode"),
        current_directory=None if remote else session["current_directory"] or None,
        environment=None
        if remote
        else json.loads(session["environment_json"] or "null"),
    )
    stats = dict(
        created_at=session["created_at"], last_activity=session["last_activity"]
    )
    if not worker:
        stats.update(
            json.loads(session["usage_json"] or "{}") or {},
            message_count=session["message_count"],
        )
    fields = pick(
        session,
        "id session_key workspace_id user_id source_type source_provider created_at title pinned",
    )
    fields.update(
        provider_kind=agent["provider_kind"],
        project_id=None if remote else session["project_id"] or None,
        workspace_user_id=session["workspace_user_id"] or None,
        generation=generation,
        read_only=1,
        settings=json.dumps(settings),
        initial_statistics=json.dumps(stats),
        binding_json=json.dumps(binding) if binding else None,
    )
    insert(db, "sessions", fields)
    entry.update(
        source_agent=agent["agent_id"],
        bound=bound,
        owner=session["user_id"],
        generation=generation,
        provider=agent["provider_kind"],
        source_project=session["project_id"] or None,
        project=fields["project_id"],
        message_count=session["message_count"],
    )
    return agent, bound


def execution_state(db, session, agent, bound):
    key = session["session_key"]
    generation = session["history_generation"]
    for row in db.execute(
        "SELECT * FROM worker.turn_admissions WHERE session_id=?", (key,)
    ):
        fields = dict(row)
        request = json.loads(row["request_json"])
        params = request.get("params", request)
        if request["type"] == "input":
            provider_identity(params, agent, bound)
            require(
                params["identity"] == dict(sessionId=key, turnId=row["turn_id"]),
                "input identity",
            )
        else:
            context(session, agent, bound, params["context"]["session"])
            require(
                params["context"]["turn_id"] == row["turn_id"], "admission identity"
            )
        fields["request_json"] = json.dumps(request)
        require(
            row["generation"] == generation
            and db.execute(
                "SELECT count(*) FROM execution_events WHERE session_id=? AND generation=? AND turn_id=? "
                "AND event_offset IN (?,?)",
                (
                    key,
                    generation,
                    row["turn_id"],
                    row["first_offset"],
                    row["last_offset"],
                ),
            ).fetchone()[0]
            == len({row["first_offset"], row["last_offset"]}),
            "admission offsets",
        )
        insert(db, "turn_admissions", fields)
    for table in (
        "turn_checkpoints",
        "session_history_supplements",
        "session_title_results",
        "dream_formations",
        "worktree_operations",
        "worktree_bindings",
    ):
        for row in db.execute(
            f"SELECT * FROM worker.{table} WHERE session_id=?", (key,)
        ):
            if "generation" in row.keys():
                require(row["generation"] == generation, table + " generation")
            if "user_id" in row.keys():
                require(row["user_id"] == session["user_id"], table + " owner")
            insert(db, table, dict(row))
    for row in db.execute(
        "SELECT * FROM worker.automation_sessions WHERE session_id=?", (key,)
    ):
        require(
            row["owner"] == session["user_id"]
            and not row["remote"]
            and not row["imported"],
            "automation ownership",
        )
        data = json.loads(row["context_json"])
        context(session, agent, bound, data["session"])
        insert(
            db,
            "automation_sessions",
            dict(
                pick(row, "session_id owner coordinator_id"),
                context_json=json.dumps(data),
            ),
        )
        for definition in db.execute(
            "SELECT * FROM worker.automation_definitions WHERE session_id=?", (key,)
        ):
            body = json.loads(definition["body"])
            require(
                body["id"] == definition["id"]
                and body["sessionId"] == key
                and (
                    body["status"] in ("stopped", "completed", "paused")
                    or definition["cleared"]
                )
                and not definition["pending_turn_id"],
                "automation dispatch",
            )
            insert(
                db,
                "automation_definitions",
                pick(
                    definition,
                    "id session_id kind body activation_turn_id activation_call_id pending_turn_id cleared",
                ),
            )


def acp_binding(db, source, session, entry):
    provider = entry["provider"]
    key = session["session_key"]
    owner = session["workspace_user_id"] or session["user_id"]
    # v0.1.23 provider-acp/src/binding.rs length-prefixed each UTF-8 component.
    digest = hashlib.sha256()
    for component in (
        provider,
        session["workspace_id"],
        owner,
        session["agent_id"],
        key,
    ):
        data = component.encode()
        digest.update(len(data).to_bytes(8, "big") + data)
    path = source / "data/acp" / (digest.hexdigest() + ".json")
    if not path.is_file() or path.resolve() != path:
        entry["reasons"].append("missing ACP binding")
        return
    body = path.read_text()
    native = json.loads(body)
    workspace = json.loads(
        db.execute(
            "SELECT binding_json FROM sessions WHERE session_key=?", (key,)
        ).fetchone()[0]
    )["workspace"]
    directories = {workspace["root"]}
    directories.update(
        row[0]
        for row in db.execute(
            "SELECT json_extract(request_json,'$.params.context.working_directory') FROM turn_admissions WHERE session_id=?",
            (key,),
        )
    )
    turns = {
        row[0]
        for row in db.execute(
            "SELECT turn_id FROM turn_checkpoints WHERE session_id=?", (key,)
        )
    }
    if (
        not native.get("session_id")
        or not native.get("cwd")
        or native["cwd"] not in directories
        or native.get("forked_from")
        or not set(native.get("turn_ends", {})).issubset(turns)
    ):
        entry["reasons"].append("unverified ACP binding")
        return
    db.execute(
        "INSERT INTO native_session_bindings VALUES(?,?,?,?,?,?,?,?)",
        (
            provider,
            provider,
            session["workspace_id"],
            owner,
            session["agent_id"] if entry["bound"] else "",
            key,
            body,
            session["last_activity"],
        ),
    )
    entry["native_binding"] = digest.hexdigest()


def relationships(db, result):
    for agent in db.execute(
        "SELECT * FROM prod.agent_definition_observations WHERE node_id='embedded'"
    ):
        key = agent["conversation_session_id"] or None
        result["agents"][agent["agent_id"]] = dict(
            conversation_session=key,
            system=bool(agent["system"]),
            provider=agent["provider_kind"],
        )
        owner = db.execute(
            "SELECT user_id FROM sessions WHERE session_key=?", (key,)
        ).fetchone()
        if key and not owner:
            result["pending"].append("agent:" + agent["agent_id"])
            continue
        db.execute(
            "INSERT INTO agents(agent_id,user_id,conversation_session_id,name_key,system,retired,created_at,updated_at) "
            "VALUES(?,?,?,lower(trim(?)),?,?,?,?)",
            (
                agent["agent_id"],
                owner[0] if owner else "",
                key,
                "" if agent["system"] else agent["name"],
                agent["system"],
                agent["retired"],
                agent["created_at"],
                agent["observed_at"],
            ),
        )
    children = db.execute("""
        SELECT p.*,s.provider_kind FROM prod.sessions p JOIN sessions s USING(session_key)
        WHERE length(p.parent_session_id)>0 ORDER BY p.id""")
    for row in children:
        key = row["session_key"]
        root = row["tree_root_session_id"]
        parent = row["parent_session_id"]
        entry = result["sessions"][key]
        entry["parent"] = parent
        try:
            require(
                root and row["agent_path"] and row["parent_turn_id"],
                "unverified parent boundary",
            )
            for linked in (parent, root):
                require(
                    linked != key
                    and db.execute(
                        """
                    SELECT 1 FROM sessions s JOIN prod.sessions p USING(session_key)
                    WHERE s.session_key=? AND s.user_id=? AND s.workspace_id=? AND p.agent_id=?
                    AND coalesce(nullif(p.tree_root_session_id,''),s.session_key)=?""",
                        (
                            linked,
                            row["user_id"],
                            row["workspace_id"],
                            row["agent_id"],
                            root,
                        ),
                    ).fetchone(),
                    "tree owner",
                )
            parent_ref = dict(sessionId=parent, turnId=row["parent_turn_id"])
            child = db.execute(
                "SELECT * FROM worker.child_sessions WHERE session_id=?", (key,)
            ).fetchone()
            if child:
                require(
                    child["root_id"] == root
                    and json.loads(child["parent_json"]) == parent_ref
                    and all(
                        child[c] == row[c]
                        for c in ("agent_path", "workspace_id", "agent_id", "user_id")
                    ),
                    "child binding",
                )
            owner = db.execute(
                "SELECT * FROM worker.child_tree_owners WHERE root_id=?", (root,)
            ).fetchone()
            if owner:
                require(
                    all(
                        owner[c] == row[c]
                        for c in ("workspace_id", "agent_id", "user_id")
                    ),
                    "tree owner",
                )
            insert(
                db,
                "child_sessions",
                dict(
                    pick(
                        row,
                        "agent_path provider_kind user_id workspace_id created_at last_activity",
                    ),
                    session_id=key,
                    root_id=root,
                    parent_json=json.dumps(parent_ref),
                    model_json=child["model_json"] if child else None,
                ),
            )
            db.execute(
                "INSERT INTO child_tree_owners VALUES(?,?,?,?,?) ON CONFLICT(root_id) DO NOTHING",
                (
                    root,
                    owner["account"] if owner else None,
                    row["provider_kind"],
                    row["user_id"],
                    row["workspace_id"],
                ),
            )
            db.execute(
                "UPDATE sessions SET tree_root_session_id=? WHERE session_key=?",
                (root, key),
            )
        except (Pending, sqlite3.IntegrityError):
            entry["reasons"].append("unresolved child or fork identity")


def convert(db, source, stage, codec):
    db.row_factory = sqlite3.Row
    db.execute("PRAGMA foreign_keys=ON")
    db.execute("PRAGMA temp_store=MEMORY")
    db.execute("PRAGMA journal_mode=DELETE")
    db.execute("PRAGMA cache_size=-160000")
    for alias, name in (("prod", "talos.db"), ("worker", "worker/execution.sqlite")):
        path = source / "data" / name
        if Path(str(path) + "-wal").exists() or not path.is_file():
            raise RuntimeError("Requires closed, checkpointed SQLite backups")
        db.execute(f"ATTACH ? AS {alias}", (path.as_uri() + "?mode=ro&immutable=1",))
    db.execute("BEGIN")
    result = dict(pending=[], sessions={}, counts={})
    resources(db, source, stage, result)
    db.execute(
        "CREATE TEMP TABLE projected(product_seq INTEGER PRIMARY KEY,event_offset INTEGER UNIQUE)"
    )
    db.execute(
        "INSERT INTO projected SELECT product_event_seq,worker_offset FROM prod.worker_event_projection"
    )
    sessions = result["sessions"]
    counts = dict(
        db.execute(
            "SELECT session_id,count(*) FROM prod.agent_events GROUP BY session_id"
        )
    )
    workers = {r["session_id"]: r for r in db.execute("SELECT * FROM worker.sessions")}
    for session in db.execute("SELECT * FROM prod.sessions ORDER BY id").fetchall():
        key = session["session_key"]
        worker = workers.pop(key, None)
        entry = sessions[key] = dict(
            outcome="pending", reasons=[], product_events=counts.pop(key, 0)
        )
        db.commit()
        db.execute("SAVEPOINT item")
        try:
            agent, bound = metadata(db, session, worker, entry)
            if worker:
                if (
                    agent["retired"]
                    or not agent["enabled"]
                    or not agent["provider_available"]
                ):
                    entry["reasons"].append("unavailable provider")
                import_execution(db, source, codec, worker, entry)
                execution_state(db, session, agent, bound)
                require(
                    db.execute(
                        "SELECT 1 FROM turn_admissions WHERE session_id=?", (key,)
                    ).fetchone(),
                    "missing admission",
                )
                if entry["provider"] != "kernel":
                    acp_binding(db, source, session, entry)
                for cursor in db.execute(
                    "SELECT * FROM prod.session_dream_cursors WHERE session_id=?",
                    (key,),
                ):
                    require(
                        cursor["generation"] == worker["generation"]
                        and db.execute(
                            "SELECT 1 FROM dream_formations WHERE session_id=? AND formation_offset=?",
                            (key, cursor["formation_offset"]),
                        ).fetchone()
                        and db.execute(
                            "SELECT 1 FROM execution_events WHERE session_id=? AND event_offset=?",
                            (key, cursor["covered_until_source_seq"]),
                        ).fetchone(),
                        "dream cursor",
                    )
                    insert(db, "dream_cursors", dict(cursor))
                db.execute(
                    """UPDATE sessions SET dream_ready_offset=coalesce((SELECT max(event_offset)
                    FROM execution_events WHERE session_id=? AND json_extract(settlement_json,'$.type')='finished'),0)
                    WHERE session_key=?""",
                    (key, key),
                )
            entry["outcome"] = "read_only"
        except (Pending, sqlite3.IntegrityError) as error:
            db.execute("ROLLBACK TO item")
            entry["reasons"].append(str(error))
        db.execute("RELEASE item")
    for key, worker in workers.items():
        retired = bool(worker["retired"])
        sessions[key] = dict(
            outcome="retired" if retired else "pending",
            reasons=["no product owner"],
            execution_events=db.execute(
                "SELECT count(*) FROM worker.agent_events WHERE session_id=?", (key,)
            ).fetchone()[0],
        )
    for key in counts:
        result["pending"].append("orphan-product-events:" + key)
    db.execute("DELETE FROM sqlite_sequence WHERE name='execution_events'")
    db.execute(
        "INSERT INTO sqlite_sequence VALUES('execution_events',coalesce((SELECT max(event_offset) FROM worker.agent_events),0))"
    )
    for key, entry in sessions.items():
        if entry["outcome"] != "read_only":
            continue
        db.commit()
        db.execute("SAVEPOINT history")
        try:
            import_history(db, codec, key, entry["generation"], entry)
            require(
                entry["product_events"]
                == entry.get("projected_events", 0)
                + entry["history_events"]
                + entry["notices"]
                + entry["archived_events"],
                "event accounting",
            )
        except (Pending, sqlite3.IntegrityError) as error:
            db.execute("ROLLBACK TO history")
            entry["reasons"].append(str(error))
        db.execute("RELEASE history")
    relationships(db, result)
    db.execute("""INSERT INTO turn_usage SELECT u.id,u.user_id,u.usage_kind,u.session_id,u.turn_id,u.last_request_id,
        u.model_provider,u.model_id,u.input_tokens,u.output_tokens,u.total_tokens,u.reasoning_tokens,
        u.cache_creation_input_tokens,u.cache_read_input_tokens,u.usage_available,u.finalized,u.usage_date,u.timezone,
        u.completed_at_ms FROM prod.profile_turn_usage u JOIN sessions s ON u.session_id=s.session_key
        AND u.user_id=s.user_id""")
    result["pending"].extend(
        "usage:" + str(r[0])
        for r in db.execute(
            "SELECT id FROM prod.profile_turn_usage EXCEPT SELECT id FROM turn_usage"
        )
    )
    # Preserve the product timeline order even when execution offsets interleave.
    db.execute("""UPDATE timeline SET event_seq=-m.product_seq,persisted_at=p.persisted_at
        FROM projected m JOIN prod.agent_events p ON p.event_seq=m.product_seq
        WHERE timeline.execution_event_offset=m.event_offset""")
    db.execute("UPDATE timeline SET event_seq=1125899906842624-event_seq")
    db.execute(
        "UPDATE sqlite_sequence SET seq=coalesce((SELECT max(event_seq) FROM timeline),seq) WHERE name='timeline'"
    )
    for key, entry in sessions.items():
        if entry["outcome"] == "retired":
            continue
        if entry["reasons"]:
            result["pending"].append("session:" + key)
        elif entry.get("projected_events"):
            db.execute("UPDATE sessions SET read_only=0 WHERE session_key=?", (key,))
            entry["outcome"] = "imported"
    for table in (
        "sessions",
        "projects",
        "agents",
        "child_sessions",
        "execution_events",
        "timeline",
        "files",
        "native_session_bindings",
        "dream_cursors",
        "turn_usage",
        "turn_checkpoints",
        "turn_admissions",
        "automation_definitions",
    ):
        result["counts"][table] = db.execute(
            f"SELECT count(*) FROM {table}"
        ).fetchone()[0]
    if (
        db.execute("PRAGMA main.integrity_check").fetchone()[0] != "ok"
        or db.execute("PRAGMA main.foreign_key_check").fetchone()
    ):
        raise RuntimeError("Stage integrity")
    db.commit()
    return result


def import_database(source: Path, stage: Path, codec: Path = CODEC) -> dict:
    source, stage = source.resolve(), stage.resolve()
    target = stage / "data/talos.db"
    if (
        target.resolve() != target
        or stage.is_relative_to(source)
        or source.is_relative_to(stage)
        or target.exists()
        or (stage / "data/history").exists()
    ):
        raise ValueError("Expected fresh, isolated staging data")
    target.parent.mkdir(mode=0o700, parents=True, exist_ok=True)
    with subprocess.Popen(
        [codec, target], stdin=subprocess.PIPE, stdout=subprocess.PIPE
    ) as process:
        if process.stdout.readline() != b"ready\n":
            raise RuntimeError("Native schema initialization")
        with closing(sqlite3.connect(target.as_uri(), uri=True)) as db:
            result = convert(db, source, stage, process)
        process.stdin.write(b'["",0,0,0]\n')
        process.stdin.close()
        if process.wait():
            raise RuntimeError("Native history verification")
    return result
