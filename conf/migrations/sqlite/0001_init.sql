-- Talos single-node SQLite initial schema (breaking reset, zero legacy migrations).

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

CREATE TABLE agent_bindings (
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    conversation_session_id TEXT,
    name_key TEXT NOT NULL,
    system INTEGER NOT NULL CHECK (system IN (0, 1)),
    retired INTEGER NOT NULL CHECK (retired IN (0, 1)),
    created_at INTEGER NOT NULL,
    pending INTEGER NOT NULL DEFAULT 0 CHECK (pending IN (0, 1)),
    lease_token_hash BLOB,
    CHECK (pending = 0 OR (conversation_session_id IS NULL AND system = 0 AND retired = 0))
);

CREATE INDEX active_agent_binding_names
    ON agent_bindings(name_key)
    WHERE retired = 0 AND system = 0;
CREATE UNIQUE INDEX agent_binding_identity
    ON agent_bindings(node_id, agent_id)
    WHERE pending = 0;
CREATE UNIQUE INDEX pending_agent_binding_names
    ON agent_bindings(node_id, agent_id, name_key)
    WHERE pending = 1;

CREATE TABLE projects (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    project_id TEXT UNIQUE NOT NULL,
    user_id TEXT NOT NULL,
    execution_node_id TEXT NOT NULL DEFAULT 'embedded' CHECK (length(trim(execution_node_id)) > 0),
    state TEXT NOT NULL DEFAULT 'active' CHECK (state IN ('pending', 'active', 'retiring'))
);

CREATE INDEX projects_owner_node ON projects(user_id, execution_node_id);

CREATE TABLE sessions (
    id INTEGER PRIMARY KEY AUTOINCREMENT,
    session_key TEXT UNIQUE NOT NULL,
    agent_id TEXT NOT NULL CHECK (length(trim(agent_id)) > 0),
    workspace_id TEXT NOT NULL CHECK (length(trim(workspace_id)) > 0),
    project_id TEXT,
    user_id TEXT NOT NULL CHECK (length(trim(user_id)) > 0),
    source_type TEXT NOT NULL CHECK (source_type IN ('http', 'desktop', 'im', 'cli', 'ws', 'system')),
    source_provider TEXT NOT NULL CHECK (source_provider IN ('http', 'sdk', 'cli', 'telegram', 'websocket', 'system')),
    created_at INTEGER NOT NULL,
    tree_root_session_id TEXT,
    execution_node_id TEXT NOT NULL DEFAULT 'embedded' CHECK (length(trim(execution_node_id)) > 0),
    workspace_user_id TEXT,
    session_kind TEXT NOT NULL DEFAULT 'standard' CHECK (session_kind IN ('standard', 'talo')),
    read_only INTEGER NOT NULL DEFAULT 0 CHECK (read_only IN (0, 1))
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

-- Temporary until Phase 4 retires control-plane / managed_workers.
CREATE TABLE managed_workers (
    instance_id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL UNIQUE,
    node_id TEXT NOT NULL UNIQUE REFERENCES agent_nodes(node_id),
    short_id TEXT NOT NULL UNIQUE CHECK (length(short_id) = 8),
    image TEXT NOT NULL,
    revision INTEGER NOT NULL CHECK (revision > 0),
    generation INTEGER NOT NULL CHECK (generation > 0),
    desired TEXT NOT NULL CHECK (desired IN ('running', 'idle_sleep', 'manual_stop', 'deleting')),
    operation TEXT CHECK (operation IN ('create', 'start', 'wake', 'sleep', 'stop', 'reset', 'delete')),
    step TEXT NOT NULL CHECK (
        step IN (
            'provision',
            'ensure',
            'start',
            'wait',
            'stop',
            'remove_for_reset',
            'remove_for_delete',
            'remove_home',
            'recover_credential',
            'finalize_delete',
            'stable'
        )
    ),
    home_ready INTEGER NOT NULL CHECK (home_ready IN (0, 1)),
    last_activity_at INTEGER NOT NULL,
    operation_at INTEGER NOT NULL,
    error TEXT CHECK (error IS NULL OR json_valid(error)),
    conversation_session_id TEXT,
    wake_session_id TEXT REFERENCES sessions(session_key) ON DELETE SET NULL,
    wake_due_at INTEGER
);

CREATE UNIQUE INDEX managed_workers_conversation_session_idx
    ON managed_workers(conversation_session_id);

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
    DELETE FROM agent_bindings WHERE pending = 1 AND node_id = NEW.node_id;
    UPDATE agent_bindings SET retired = 1, name_key = '' WHERE pending = 0 AND node_id = NEW.node_id;
END;

CREATE TRIGGER revoke_inserted_agent_bindings AFTER INSERT ON agent_nodes
WHEN NEW.revoked = 1
BEGIN
    DELETE FROM agent_bindings WHERE pending = 1 AND node_id = NEW.node_id;
    UPDATE agent_bindings SET retired = 1, name_key = '' WHERE pending = 0 AND node_id = NEW.node_id;
END;
