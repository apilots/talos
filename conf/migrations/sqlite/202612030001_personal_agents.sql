CREATE TABLE agents (
    user_id TEXT NOT NULL,
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    avatar_type TEXT NOT NULL CHECK (avatar_type IN ('preset', 'image')),
    avatar_shape TEXT,
    avatar_color TEXT,
    avatar_file_id TEXT,
    model_selection_json TEXT,
    revision INTEGER NOT NULL CHECK (revision > 0),
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (user_id, node_id, agent_id),
    CHECK ((avatar_type = 'preset' AND avatar_shape IS NOT NULL AND avatar_color IS NOT NULL AND avatar_file_id IS NULL)
        OR (avatar_type = 'image' AND avatar_shape IS NULL AND avatar_color IS NULL AND avatar_file_id IS NOT NULL))
);

CREATE TABLE agent_definition_observations (
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    conversation_session_id TEXT,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    provider_kind TEXT NOT NULL CHECK (provider_kind IN ('kernel')),
    definition_revision INTEGER NOT NULL CHECK (definition_revision >= 0),
    system INTEGER NOT NULL CHECK (system IN (0, 1)),
    retired INTEGER NOT NULL DEFAULT 0 CHECK (retired IN (0, 1)),
    created_at INTEGER NOT NULL,
    observed_at INTEGER NOT NULL,
    PRIMARY KEY (node_id, agent_id)
);

CREATE INDEX active_agent_definition_names ON agent_definition_observations(lower(name))
    WHERE retired = 0 AND system = 0;

-- In-flight or uncertain Worker writes. Active observations carry committed names.
CREATE TABLE agent_name_reservations (
    name_key TEXT NOT NULL,
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    lease_token_hash BLOB,
    PRIMARY KEY (name_key, node_id, agent_id),
    FOREIGN KEY (node_id) REFERENCES agent_nodes(node_id) ON DELETE CASCADE
);
CREATE INDEX agent_name_reservations_target ON agent_name_reservations(node_id, agent_id);
