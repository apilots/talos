-- Keep the observed Agent binding and uncertain name claims in the same table.
-- An Agent may temporarily hold several names while a Worker write is unresolved.
DROP TRIGGER IF EXISTS protect_pending_agent;
ALTER TABLE agent_bindings RENAME TO previous_agent_bindings;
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
INSERT INTO agent_bindings(node_id, agent_id, conversation_session_id, name_key, system, retired, created_at)
SELECT node_id, agent_id, conversation_session_id, name_key, system, retired, created_at
FROM previous_agent_bindings;
INSERT INTO agent_bindings(node_id, agent_id, name_key, system, retired, created_at, pending, lease_token_hash)
SELECT node_id, agent_id, name_key, 0, 0, 0, 1, lease_token_hash
FROM agent_name_reservations;
DROP TABLE previous_agent_bindings;
DROP TABLE agent_name_reservations;
CREATE UNIQUE INDEX agent_binding_identity ON agent_bindings(node_id, agent_id)
    WHERE pending = 0;
CREATE UNIQUE INDEX pending_agent_binding_names ON agent_bindings(node_id, agent_id, name_key)
    WHERE pending = 1;
CREATE INDEX active_agent_binding_names ON agent_bindings(name_key)
    WHERE retired = 0 AND system = 0;
