-- Talos Connections control-plane schema (zero business tables).
-- Owns Computer registration, credentials, leases, health/system snapshots, and revocation.

CREATE TABLE agent_nodes (
    node_id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL,
    display_name TEXT NOT NULL,
    status TEXT NOT NULL DEFAULT 'enabled' CHECK (status IN ('enabled', 'disabled')),
    health TEXT NOT NULL DEFAULT 'unknown' CHECK (health IN ('unknown', 'healthy', 'degraded')),
    credential_hash BLOB,
    credential_expires_at INTEGER,
    lease_token_hash BLOB,
    lease_expires_at INTEGER,
    last_heartbeat_at INTEGER,
    system_info TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK (
        revoked IN (0, 1) AND (
            revoked = 0 OR (
                status = 'disabled'
                AND display_name = ''
                AND credential_hash IS NULL
                AND credential_expires_at IS NULL
                AND lease_token_hash IS NULL
                AND lease_expires_at IS NULL
                AND last_heartbeat_at IS NULL
                AND health = 'unknown'
                AND system_info IS NULL
                AND created_at = 0
                AND updated_at = 0
            )
        )
    )
);

CREATE UNIQUE INDEX agent_nodes_owner_display_name
    ON agent_nodes(owner_user_id, lower(trim(display_name)))
    WHERE revoked = 0;

CREATE INDEX agent_nodes_owner
    ON agent_nodes(owner_user_id, created_at DESC, node_id);

CREATE TRIGGER protect_revoked_computer BEFORE UPDATE ON agent_nodes
WHEN OLD.revoked <> 0
BEGIN
    SELECT RAISE(ABORT, 'Computer registration was deleted');
END;

CREATE TRIGGER retain_revoked_computer BEFORE DELETE ON agent_nodes
WHEN OLD.revoked <> 0
BEGIN
    SELECT RAISE(ABORT, 'Computer registration was deleted');
END;

CREATE TABLE management_host_identity (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    host_id TEXT NOT NULL
);
