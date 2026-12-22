CREATE TABLE execution_sessions (
    session_id TEXT PRIMARY KEY,
    binding_json TEXT NOT NULL,
    generation INTEGER NOT NULL DEFAULT 0,
    active_turn_id TEXT,
    retired INTEGER NOT NULL DEFAULT 0,
    memory_processed_until INTEGER NOT NULL DEFAULT 0,
    retired_log_generation INTEGER,
    forked_from_session_id TEXT,
    forked_at_turn_id TEXT,
    log_end INTEGER NOT NULL DEFAULT 0,
    dream_ready_offset INTEGER NOT NULL DEFAULT 0,
    delivered_offset INTEGER NOT NULL DEFAULT 0
);

CREATE TABLE turn_admissions (
    session_id TEXT NOT NULL REFERENCES execution_sessions(session_id),
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    input_id TEXT NOT NULL,
    request_json TEXT NOT NULL,
    first_offset INTEGER NOT NULL,
    last_offset INTEGER NOT NULL,
    activated_goal_json TEXT,
    loop_decision_json TEXT,
    accounted_tokens INTEGER NOT NULL DEFAULT 0 CHECK(accounted_tokens>=0),
    goal_evidence TEXT,
    PRIMARY KEY (session_id, generation, turn_id, input_id)
);

CREATE TABLE execution_events (
    event_offset INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES execution_sessions(session_id),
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
    cancellation_requested INTEGER NOT NULL DEFAULT 0
    CHECK (cancellation_requested IN (0, 1)),
    PRIMARY KEY (session_id, generation, turn_id)
);

CREATE TABLE session_history_supplements (
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    supplement_json TEXT NOT NULL,
    PRIMARY KEY (session_id, generation, turn_id)
);

CREATE UNIQUE INDEX turn_admissions_command_identity ON turn_admissions(session_id, generation, input_id);

CREATE INDEX execution_events_replay ON execution_events(session_id, generation, event_offset);

CREATE TABLE dream_formations (
    formation_offset INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES execution_sessions(session_id),
    generation INTEGER NOT NULL,
    formation_json TEXT NOT NULL
);

CREATE INDEX dream_formations_replay ON dream_formations(session_id, generation, formation_offset);

CREATE TABLE session_title_results (
    session_id TEXT NOT NULL REFERENCES execution_sessions(session_id),
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    result_json TEXT NOT NULL,
    PRIMARY KEY(session_id, generation, turn_id)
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
    PRIMARY KEY(session_id, turn_id, operation_id)
);

CREATE INDEX execution_events_history_messages
    ON execution_events(session_id, generation, turn_id, event_kind, message_id, event_offset)
    WHERE message_id IS NOT NULL;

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

CREATE INDEX child_session_page ON child_sessions(root_id, last_activity DESC, session_id);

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

CREATE INDEX automation_owner ON automation_sessions(owner,session_id);

CREATE TABLE automation_definitions (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES automation_sessions(session_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('goal','loop')),
    body TEXT NOT NULL CHECK(json_extract(body,'$.id')=id AND json_extract(body,'$.sessionId')=session_id),
    status TEXT GENERATED ALWAYS AS (json_extract(body,'$.status')) VIRTUAL,
    created_at INTEGER GENERATED ALWAYS AS (json_extract(body,'$.createdAt')) VIRTUAL,
    activation_turn_id TEXT,
    activation_call_id TEXT,
    pending_turn_id TEXT,
    cleared INTEGER NOT NULL DEFAULT 0,
    UNIQUE(session_id,activation_turn_id,activation_call_id)
);

CREATE UNIQUE INDEX unfinished_goal ON automation_definitions(session_id)
    WHERE kind='goal' AND status IN ('active','paused');

CREATE INDEX definitions_by_session ON automation_definitions(session_id,kind,created_at,id);

CREATE INDEX definitions_by_state ON automation_definitions(status,session_id) WHERE cleared=0;

CREATE INDEX pending_automation ON execution_events(event_offset) WHERE automation_pending=1;

CREATE INDEX turn_admissions_input_lookup ON turn_admissions(input_id);

CREATE TABLE project_details (
    project_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    name TEXT,
    directory TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (user_id, directory),
    CHECK ((name IS NULL) = (directory IS NULL))
);

CREATE TABLE agent_presentation (
    user_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    shape TEXT NOT NULL,
    color TEXT NOT NULL,
    file_id TEXT NOT NULL,
    model_selection TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK(revision>0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY(user_id,agent_id),
    CHECK ((file_id='' AND shape<>'' AND color<>'') OR (file_id<>'' AND shape='' AND color=''))
);

CREATE TABLE session_display (
    session_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    title TEXT,
    pinned INTEGER NOT NULL,
    settings BLOB,
    initial_statistics BLOB
);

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
    UNIQUE(session_id, generation, turn_id, notice_key)
);

INSERT INTO sqlite_sequence(name, seq) VALUES('timeline', 1125899906842624);

CREATE INDEX timeline_order ON timeline(session_id,generation,event_seq);

CREATE INDEX timeline_turn ON timeline(session_id,generation,turn_id,worker_offset);

CREATE TABLE dream_cursors (
    session_id TEXT PRIMARY KEY REFERENCES execution_sessions(session_id) ON DELETE CASCADE,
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
    UNIQUE(session_id, turn_id)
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

CREATE INDEX outstanding_effects ON execution_events(session_id,generation,event_offset)
    WHERE settlement_json IS NOT NULL AND settled=0;
