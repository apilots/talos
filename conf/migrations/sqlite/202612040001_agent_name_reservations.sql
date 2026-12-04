CREATE TABLE agent_name_reservations (
    name_key TEXT NOT NULL COLLATE NOCASE PRIMARY KEY,
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    FOREIGN KEY (node_id) REFERENCES agent_nodes(node_id) ON DELETE CASCADE
);
