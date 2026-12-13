-- Provider identifiers are validated by the Worker contracts, not a fixed storage catalog.
CREATE TABLE agent_definition_observations_next (
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    conversation_session_id TEXT,
    name TEXT NOT NULL,
    enabled INTEGER NOT NULL CHECK (enabled IN (0, 1)),
    provider_kind TEXT NOT NULL,
    provider_available INTEGER NOT NULL DEFAULT 1 CHECK (provider_available IN (0, 1)),
    definition_revision INTEGER NOT NULL CHECK (definition_revision >= 0),
    system INTEGER NOT NULL CHECK (system IN (0, 1)),
    retired INTEGER NOT NULL DEFAULT 0 CHECK (retired IN (0, 1)),
    created_at INTEGER NOT NULL,
    observed_at INTEGER NOT NULL,
    PRIMARY KEY (node_id, agent_id)
);
INSERT INTO agent_definition_observations_next (
    node_id, agent_id, conversation_session_id, name, enabled, provider_kind,
    provider_available, definition_revision, system, retired, created_at, observed_at
)
SELECT node_id, agent_id, conversation_session_id, name, enabled, provider_kind,
    1, definition_revision, system, retired, created_at, observed_at
FROM agent_definition_observations;
DROP TABLE agent_definition_observations;
ALTER TABLE agent_definition_observations_next RENAME TO agent_definition_observations;
CREATE INDEX active_agent_definition_names ON agent_definition_observations(lower(name))
    WHERE retired = 0 AND system = 0;
