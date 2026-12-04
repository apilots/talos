-- Preserve uncertain writes and allow the same name in independent Computer owner domains.
ALTER TABLE agent_name_reservations RENAME TO previous_agent_name_reservations;

CREATE TABLE agent_name_reservations (
    name_key TEXT NOT NULL,
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    lease_token_hash BLOB,
    PRIMARY KEY (name_key, node_id, agent_id),
    FOREIGN KEY (node_id) REFERENCES agent_nodes(node_id) ON DELETE CASCADE
);

INSERT INTO agent_name_reservations (name_key, node_id, agent_id, lease_token_hash)
SELECT r.name_key, r.node_id, r.agent_id, n.lease_token_hash
FROM previous_agent_name_reservations r JOIN agent_nodes n ON n.node_id = r.node_id;

DROP TABLE previous_agent_name_reservations;
CREATE INDEX agent_name_reservations_target ON agent_name_reservations(node_id, agent_id);
