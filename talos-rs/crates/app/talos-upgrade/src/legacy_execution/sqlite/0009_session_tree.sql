-- A registered child need not have a first Turn or execution binding yet.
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

-- A shared Workspace namespace does not identify the authenticated account.
-- NULL is reserved for the trusted local host.
CREATE TABLE child_tree_owners (
    root_id TEXT PRIMARY KEY,
    account TEXT,
    agent_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    workspace_id TEXT NOT NULL
);
