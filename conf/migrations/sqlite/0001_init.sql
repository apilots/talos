-- Talos single-node unified SQLite initial schema (breaking reset, zero legacy migrations).

CREATE TABLE management_host_identity (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    host_id TEXT NOT NULL CHECK (host_id <> '')
);

CREATE TABLE agent_nodes (
    node_id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT,
    display_name TEXT NOT NULL,
    mode TEXT NOT NULL CHECK (mode IN ('embedded', 'remote')),
    endpoint TEXT,
    status TEXT NOT NULL DEFAULT 'enabled' CHECK (status IN ('enabled', 'disabled')),
    credential_hash BLOB,
    credential_expires_at INTEGER,
    lease_token_hash BLOB,
    lease_expires_at INTEGER,
    last_heartbeat_at INTEGER,
    health TEXT NOT NULL DEFAULT 'unknown' CHECK (health IN ('unknown', 'healthy', 'degraded')),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    system_info TEXT CHECK (system_info IS NULL OR json_valid(system_info)),
    product_owner TEXT CHECK (product_owner IN ('computer', 'server')),
    revoked INTEGER NOT NULL DEFAULT 0 CHECK (
        revoked IN (0, 1, 2)
        AND (
            revoked = 0
            OR (
                mode = 'remote'
                AND status = 'disabled'
                AND display_name = ''
                AND endpoint IS NULL
                AND credential_hash IS NULL
                AND credential_expires_at IS NULL
                AND lease_token_hash IS NULL
                AND lease_expires_at IS NULL
                AND last_heartbeat_at IS NULL
                AND health = 'unknown'
                AND system_info IS NULL
                AND product_owner IS NULL
                AND created_at = 0
                AND updated_at = 0
            )
        )
    ),
    deletion_instance_id TEXT,
    deletion_generation INTEGER,
    session_limit INTEGER,
    project_limit INTEGER,
    CHECK (
        (
            mode = 'remote'
            AND owner_user_id IS NOT NULL
            AND length(trim(owner_user_id)) > 0
            AND (endpoint IS NULL OR length(trim(endpoint)) > 0)
            AND (
                (credential_hash IS NULL AND credential_expires_at IS NULL)
                OR (
                    credential_hash IS NOT NULL
                    AND length(credential_hash) = 32
                    AND credential_expires_at IS NOT NULL
                )
            )
        )
        OR (
            mode = 'embedded'
            AND owner_user_id IS NULL
            AND endpoint IS NULL
            AND credential_hash IS NULL
            AND credential_expires_at IS NULL
            AND lease_token_hash IS NULL
        )
    ),
    CHECK (
        (lease_token_hash IS NULL AND lease_expires_at IS NULL)
        OR (
            lease_token_hash IS NOT NULL
            AND length(lease_token_hash) = 32
            AND credential_hash IS NOT NULL
            AND credential_expires_at IS NOT NULL
            AND lease_expires_at IS NOT NULL
            AND lease_expires_at <= credential_expires_at
        )
    )
);

CREATE INDEX agent_nodes_owner ON agent_nodes(owner_user_id);
CREATE UNIQUE INDEX deleted_instance_identity
    ON agent_nodes(deletion_instance_id)
    WHERE revoked = 1 AND deletion_instance_id IS NOT NULL;

CREATE TABLE agents (
    node_id TEXT NOT NULL DEFAULT 'embedded',
    agent_id TEXT NOT NULL,
    user_id TEXT NOT NULL DEFAULT '',
    conversation_session_id TEXT,
    name_key TEXT NOT NULL DEFAULT '',
    system INTEGER NOT NULL DEFAULT 0 CHECK (system IN (0, 1)),
    retired INTEGER NOT NULL DEFAULT 0 CHECK (retired IN (0, 1)),
    created_at INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0,
    pending INTEGER NOT NULL DEFAULT 0 CHECK (pending IN (0, 1)),
    lease_token_hash BLOB,
    shape TEXT,
    color TEXT,
    file_id TEXT,
    model_selection TEXT,
    revision INTEGER NOT NULL DEFAULT 0,
    CHECK (pending = 0 OR (conversation_session_id IS NULL AND system = 0 AND retired = 0)),
    CHECK (
        revision = 0
        OR (
            user_id <> ''
            AND (
                (coalesce(file_id, '') = '' AND coalesce(shape, '') <> '' AND coalesce(color, '') <> '')
                OR (coalesce(file_id, '') <> '' AND coalesce(shape, '') = '' AND coalesce(color, '') = '')
            )
        )
    )
);

CREATE INDEX active_agent_binding_names
    ON agents(node_id, name_key)
    WHERE retired = 0 AND system = 0;
CREATE UNIQUE INDEX active_agent_names
    ON agents(node_id, name_key)
    WHERE pending = 0 AND retired = 0 AND system = 0 AND name_key <> '';
CREATE UNIQUE INDEX pending_agent_names
    ON agents(node_id, name_key)
    WHERE pending = 1 AND name_key <> '';
CREATE UNIQUE INDEX agent_binding_identity
    ON agents(node_id, agent_id, user_id)
    WHERE pending = 0;
CREATE UNIQUE INDEX pending_agent_binding_names
    ON agents(node_id, agent_id, name_key)
    WHERE pending = 1;

CREATE TABLE projects (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT UNIQUE NOT NULL,
    user_id TEXT NOT NULL,
    execution_node_id TEXT NOT NULL DEFAULT 'embedded' CHECK (length(trim(execution_node_id)) > 0),
    state TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('pending', 'active', 'retiring')),
    name TEXT,
    directory TEXT,
    created_at INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0,
    CHECK ((name IS NULL) = (directory IS NULL))
);

CREATE INDEX projects_owner_node ON projects(user_id, execution_node_id);
CREATE UNIQUE INDEX projects_owner_directory
    ON projects(user_id, directory)
    WHERE directory IS NOT NULL;

CREATE TABLE sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_key TEXT UNIQUE NOT NULL,
    agent_id TEXT NOT NULL DEFAULT 'default' CHECK (length(trim(agent_id)) > 0),
    workspace_id TEXT NOT NULL DEFAULT 'default' CHECK (length(trim(workspace_id)) > 0),
    project_id TEXT,
    user_id TEXT NOT NULL DEFAULT 'anonymous' CHECK (length(trim(user_id)) > 0),
    source_type TEXT NOT NULL DEFAULT 'system' CHECK (source_type IN ('http', 'desktop', 'im', 'cli', 'ws', 'system')),
    source_provider TEXT NOT NULL DEFAULT 'system' CHECK (source_provider IN ('http', 'sdk', 'cli', 'telegram', 'websocket', 'system')),
    created_at INTEGER NOT NULL DEFAULT 0,
    tree_root_session_id TEXT,
    execution_node_id TEXT NOT NULL DEFAULT 'embedded' CHECK (length(trim(execution_node_id)) > 0),
    workspace_user_id TEXT,
    session_kind TEXT NOT NULL DEFAULT 'standard' CHECK (session_kind IN ('standard')),
    read_only INTEGER NOT NULL DEFAULT 0 CHECK (read_only IN (0, 1)),
    registered INTEGER NOT NULL DEFAULT 1 CHECK (registered IN (0, 1)),
    binding_json TEXT,
    generation INTEGER NOT NULL DEFAULT 0,
    active_turn_id TEXT,
    retired INTEGER NOT NULL DEFAULT 0,
    memory_processed_until INTEGER NOT NULL DEFAULT 0,
    retired_log_generation INTEGER,
    forked_from_session_id TEXT,
    forked_at_turn_id TEXT,
    log_end INTEGER NOT NULL DEFAULT 0,
    dream_ready_offset INTEGER NOT NULL DEFAULT 0,
    delivered_offset INTEGER NOT NULL DEFAULT 0,
    title TEXT DEFAULT '',
    pinned INTEGER NOT NULL DEFAULT 0,
    settings TEXT,
    initial_statistics TEXT
);

CREATE INDEX sessions_executable_scan
    ON sessions(created_at DESC, session_key)
    WHERE read_only = 0;
CREATE INDEX sessions_owner_node_created
    ON sessions(user_id, execution_node_id, created_at DESC, session_key);
CREATE INDEX sessions_project ON sessions(project_id);
CREATE INDEX sessions_tree_root_binding
    ON sessions(tree_root_session_id)
    WHERE tree_root_session_id IS NOT NULL;

CREATE TABLE turn_admissions (
    session_id TEXT NOT NULL REFERENCES sessions(session_key),
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    input_id TEXT NOT NULL,
    request_json TEXT NOT NULL,
    first_offset INTEGER NOT NULL,
    last_offset INTEGER NOT NULL,
    activated_goal_json TEXT,
    loop_decision_json TEXT,
    accounted_tokens INTEGER NOT NULL DEFAULT 0 CHECK(accounted_tokens >= 0),
    goal_evidence TEXT,
    PRIMARY KEY (session_id, generation, turn_id, input_id)
);

CREATE UNIQUE INDEX turn_admissions_command_identity
    ON turn_admissions(session_id, generation, input_id);
CREATE INDEX turn_admissions_input_lookup
    ON turn_admissions(input_id);

CREATE TABLE execution_events (
    event_offset INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(session_key),
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    sequence INTEGER NOT NULL,
    settlement_json TEXT,
    capture_json TEXT,
    body_offset INTEGER NOT NULL DEFAULT 0 CHECK (body_offset >= 0),
    body_bytes INTEGER NOT NULL DEFAULT 0 CHECK (body_bytes >= 0),
    event_kind TEXT,
    message_id TEXT,
    message_role TEXT,
    has_title_text INTEGER NOT NULL DEFAULT 0,
    automation_pending INTEGER NOT NULL DEFAULT 0,
    settled INTEGER NOT NULL DEFAULT 0,
    usage_pending INTEGER NOT NULL DEFAULT 0,
    UNIQUE (session_id, generation, turn_id, sequence)
);

CREATE INDEX execution_events_replay
    ON execution_events(session_id, generation, event_offset);
CREATE INDEX execution_events_history_messages
    ON execution_events(session_id, generation, turn_id, event_kind, message_id, event_offset)
    WHERE message_id IS NOT NULL;
CREATE INDEX pending_automation
    ON execution_events(event_offset)
    WHERE automation_pending = 1;
CREATE INDEX outstanding_effects
    ON execution_events(session_id, generation, event_offset)
    WHERE settlement_json IS NOT NULL AND settled = 0;

CREATE TABLE turn_checkpoints (
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    waiting_sequence INTEGER CHECK (waiting_sequence > 0),
    provider_continuation_json TEXT,
    last_sequence INTEGER NOT NULL DEFAULT 0,
    metrics_json TEXT NOT NULL DEFAULT '{}',
    anchor_offset INTEGER,
    anchor_bytes INTEGER,
    cancellation_requested INTEGER NOT NULL DEFAULT 0 CHECK (cancellation_requested IN (0, 1)),
    PRIMARY KEY (session_id, generation, turn_id)
);

CREATE TABLE session_history_supplements (
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    supplement_json TEXT NOT NULL,
    PRIMARY KEY (session_id, generation, turn_id)
);

CREATE TABLE dream_formations (
    formation_offset INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(session_key),
    generation INTEGER NOT NULL,
    formation_json TEXT NOT NULL
);

CREATE INDEX dream_formations_replay
    ON dream_formations(session_id, generation, formation_offset);

CREATE TABLE session_title_results (
    session_id TEXT NOT NULL REFERENCES sessions(session_key),
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    result_json TEXT NOT NULL,
    PRIMARY KEY (session_id, generation, turn_id)
);

CREATE TABLE worktree_bindings (
    session_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    checkout_root TEXT UNIQUE NOT NULL,
    binding_json TEXT NOT NULL
);

CREATE TABLE worktree_operations (
    session_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    request_json TEXT NOT NULL,
    git_operation_id TEXT NOT NULL,
    notice_json TEXT NOT NULL,
    source_json TEXT NOT NULL,
    removal_json TEXT,
    result_json TEXT,
    PRIMARY KEY (session_id, turn_id, operation_id)
);

CREATE TABLE agent_event_tools (
    event_offset INTEGER NOT NULL REFERENCES execution_events(event_offset) ON DELETE CASCADE,
    call_id TEXT NOT NULL,
    is_result INTEGER NOT NULL CHECK (is_result IN (0, 1)),
    successful_tool_name TEXT,
    PRIMARY KEY (event_offset, call_id, is_result)
);

CREATE TABLE child_sessions (
    session_id TEXT PRIMARY KEY,
    root_id TEXT NOT NULL,
    agent_path TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL,
    parent_json TEXT NOT NULL,
    model_json TEXT,
    created_at INTEGER NOT NULL,
    last_activity INTEGER NOT NULL,
    UNIQUE (root_id, agent_path)
);

CREATE INDEX child_session_page
    ON child_sessions(root_id, last_activity DESC, session_id);

CREATE TABLE child_tree_owners (
    root_id TEXT PRIMARY KEY,
    account TEXT,
    agent_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL
);

CREATE TABLE automation_sessions (
    session_id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    context_json TEXT NOT NULL,
    remote INTEGER NOT NULL,
    coordinator_id TEXT NOT NULL,
    imported INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX automation_owner
    ON automation_sessions(owner, session_id);

CREATE TABLE automation_definitions (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES automation_sessions(session_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK (kind IN ('goal', 'loop')),
    body TEXT NOT NULL CHECK (json_extract(body, '$.id') = id AND json_extract(body, '$.sessionId') = session_id),
    status TEXT GENERATED ALWAYS AS (json_extract(body, '$.status')) VIRTUAL,
    created_at INTEGER GENERATED ALWAYS AS (json_extract(body, '$.createdAt')) VIRTUAL,
    activation_turn_id TEXT,
    activation_call_id TEXT,
    pending_turn_id TEXT,
    cleared INTEGER NOT NULL DEFAULT 0,
    UNIQUE (session_id, activation_turn_id, activation_call_id)
);

CREATE UNIQUE INDEX unfinished_goal
    ON automation_definitions(session_id)
    WHERE kind = 'goal' AND status IN ('active', 'paused');
CREATE INDEX definitions_by_session
    ON automation_definitions(session_id, kind, created_at, id);
CREATE INDEX definitions_by_state
    ON automation_definitions(status, session_id)
    WHERE cleared = 0;

CREATE TABLE timeline (
    event_seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    worker_offset INTEGER UNIQUE REFERENCES execution_events(event_offset) ON DELETE CASCADE,
    notice_json TEXT,
    notice_key TEXT,
    persisted_at INTEGER NOT NULL DEFAULT (unixepoch()),
    CHECK ((worker_offset IS NULL) <> (notice_json IS NULL)),
    UNIQUE (session_id, generation, turn_id, notice_key)
);

INSERT INTO sqlite_sequence(name, seq) VALUES('timeline', 1125899906842624);

CREATE INDEX timeline_order
    ON timeline(session_id, generation, event_seq);
CREATE INDEX timeline_turn
    ON timeline(session_id, generation, turn_id, worker_offset);

CREATE TABLE dream_cursors (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_key) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    formation_offset INTEGER NOT NULL,
    covered_until_source_seq INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE handoff_receipts (
    receipt TEXT PRIMARY KEY,
    digest BLOB NOT NULL,
    owner TEXT NOT NULL,
    kind TEXT NOT NULL,
    resource_id TEXT NOT NULL
);

CREATE TABLE cleared_session_inputs (input_id TEXT PRIMARY KEY NOT NULL) WITHOUT ROWID;

CREATE TABLE turn_usage (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    user_id TEXT NOT NULL,
    usage_kind TEXT NOT NULL,
    session_id TEXT,
    turn_id TEXT,
    last_request_id TEXT NOT NULL,
    model_provider TEXT NOT NULL,
    model_id TEXT NOT NULL,
    input_tokens INTEGER NOT NULL,
    output_tokens INTEGER NOT NULL,
    total_tokens INTEGER NOT NULL,
    reasoning_tokens INTEGER,
    cache_creation_input_tokens INTEGER,
    cache_read_input_tokens INTEGER,
    usage_available INTEGER NOT NULL,
    finalized INTEGER NOT NULL,
    usage_date TEXT,
    timezone TEXT NOT NULL,
    completed_at_ms INTEGER,
    UNIQUE (session_id, turn_id)
);

CREATE INDEX idx_usage_turn_usage_user_date
    ON turn_usage(user_id, finalized, usage_date);
CREATE INDEX idx_usage_turn_usage_user_model
    ON turn_usage(user_id, finalized, model_provider, model_id);
CREATE INDEX idx_usage_turn_usage_finalized_completed
    ON turn_usage(finalized, completed_at_ms);
CREATE UNIQUE INDEX idx_usage_model_call_usage_request
    ON turn_usage(user_id, usage_kind, last_request_id)
    WHERE usage_kind != 'turn';

CREATE TABLE IF NOT EXISTS files (
    file_id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL,
    project_id TEXT,
    storage_id TEXT,
    object_key TEXT,
    storage_peer_id TEXT,
    original_filename TEXT NOT NULL,
    mime_type TEXT,
    size_bytes INTEGER,
    status TEXT NOT NULL CHECK (status IN ('uploading', 'ready', 'deleting')),
    metadata_json TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (storage_id, object_key),
    CHECK (
        (storage_peer_id IS NULL AND storage_id IS NOT NULL AND object_key IS NOT NULL)
        OR (
            length(storage_peer_id) > 0
            AND storage_id IS NULL
            AND object_key IS NULL
            AND status = 'ready'
        )
    ),
    CHECK (
        (status = 'uploading' AND mime_type IS NULL AND size_bytes IS NULL)
        OR (status IN ('ready', 'deleting') AND mime_type IS NOT NULL AND size_bytes IS NOT NULL)
    )
);

CREATE INDEX IF NOT EXISTS idx_files_owner_created ON files(owner_user_id, created_at DESC, file_id DESC);
CREATE INDEX IF NOT EXISTS idx_files_owner_project_created ON files(owner_user_id, project_id, created_at DESC, file_id DESC);
CREATE INDEX IF NOT EXISTS idx_files_status_updated ON files(status, updated_at, file_id);

CREATE TABLE IF NOT EXISTS file_tags (
    file_id TEXT NOT NULL,
    tag TEXT NOT NULL,
    PRIMARY KEY (file_id, tag),
    FOREIGN KEY (file_id) REFERENCES files(file_id) ON DELETE CASCADE
);

CREATE INDEX IF NOT EXISTS idx_file_tags_tag_file ON file_tags(tag, file_id);

CREATE TRIGGER protect_revoked_computer BEFORE UPDATE ON agent_nodes
WHEN OLD.revoked <> 0 AND (
    NEW.node_id <> OLD.node_id
    OR NEW.owner_user_id IS NOT OLD.owner_user_id
    OR (OLD.revoked = 1 AND NEW.revoked <> 1)
    OR (NEW.revoked = 0 AND (NEW.credential_hash IS NOT NULL OR NEW.lease_token_hash IS NOT NULL))
)
BEGIN
    SELECT RAISE(ABORT, 'Computer registration was deleted');
END;

CREATE TRIGGER retain_revoked_computer BEFORE DELETE ON agent_nodes
WHEN OLD.revoked <> 0
BEGIN
    SELECT RAISE(ABORT, 'Computer registration was deleted');
END;

CREATE TRIGGER revoke_agent_bindings AFTER UPDATE OF revoked ON agent_nodes
WHEN OLD.revoked <> 1 AND NEW.revoked = 1
BEGIN
    DELETE FROM agents WHERE pending = 1 AND node_id = NEW.node_id;
    UPDATE agents SET retired = 1, name_key = '' WHERE pending = 0 AND node_id = NEW.node_id;
END;

CREATE TRIGGER revoke_inserted_agent_bindings AFTER INSERT ON agent_nodes
WHEN NEW.revoked = 1
BEGIN
    DELETE FROM agents WHERE pending = 1 AND node_id = NEW.node_id;
    UPDATE agents SET retired = 1, name_key = '' WHERE pending = 0 AND node_id = NEW.node_id;
END;

CREATE TRIGGER reset_delivery AFTER UPDATE OF generation ON sessions
WHEN NEW.generation <> OLD.generation
BEGIN
    UPDATE sessions SET delivered_offset = 0 WHERE session_key = NEW.session_key;
END;

CREATE TRIGGER append_timeline AFTER INSERT ON execution_events
BEGIN
    INSERT INTO timeline(session_id, generation, turn_id, worker_offset)
    VALUES(NEW.session_id, NEW.generation, NEW.turn_id, NEW.event_offset);
END;

PRAGMA user_version = 1;
