-- Definitions are already authoritative on the owning Computer. Keep only
-- routing, the name claim and the original ordering key for catalog cursors.
CREATE TABLE agent_bindings (
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    conversation_session_id TEXT,
    name_key TEXT NOT NULL,
    system INTEGER NOT NULL CHECK (system IN (0, 1)),
    retired INTEGER NOT NULL CHECK (retired IN (0, 1)),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (node_id, agent_id)
);
INSERT INTO agent_bindings
SELECT node_id, agent_id, conversation_session_id,
       CASE WHEN system OR retired THEN '' ELSE lower(trim(name)) END,
       system, retired, created_at
FROM agent_definition_observations;
CREATE INDEX active_agent_binding_names ON agent_bindings(name_key)
    WHERE retired = 0 AND system = 0;

-- Abort atomically if a legacy name is already held by another binding.
CREATE TEMP TABLE unique_claims (
    owner_scoped INTEGER, domain TEXT, name_key TEXT,
    PRIMARY KEY (owner_scoped, domain, name_key)
);
INSERT INTO unique_claims
SELECT n.owner_user_id IS NOT NULL, coalesce(n.owner_user_id, n.node_id), c.name_key
FROM (
    SELECT node_id, agent_id, name_key FROM agent_bindings WHERE retired=0 AND system=0
    UNION
    SELECT node_id, agent_id, name_key FROM agent_name_reservations
) c JOIN agent_nodes n USING(node_id);
DROP TABLE unique_claims;
DROP TABLE agent_definition_observations;
