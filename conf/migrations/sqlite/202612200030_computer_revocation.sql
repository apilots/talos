-- Retain revoked Computer identities in the registration table itself.
-- 0 is live, 1 is an authoritative revocation, and 2 is a legacy Sync-only marker
-- that a fresh owner-authenticated Server directory may supersede.
ALTER TABLE agent_nodes ADD COLUMN revoked INTEGER NOT NULL DEFAULT 0
    CHECK(revoked IN (0,1,2) AND (revoked=0 OR (
        mode='remote' AND status='disabled' AND display_name='' AND endpoint IS NULL
        AND credential_hash IS NULL AND credential_expires_at IS NULL
        AND lease_token_hash IS NULL AND lease_expires_at IS NULL AND last_heartbeat_at IS NULL
        AND health='unknown' AND system_info IS NULL AND product_owner IS NULL
        AND created_at=0 AND updated_at=0)));
ALTER TABLE agent_nodes ADD COLUMN deletion_instance_id TEXT;
ALTER TABLE agent_nodes ADD COLUMN deletion_generation INTEGER;
ALTER TABLE agent_nodes ADD COLUMN session_limit INTEGER;
ALTER TABLE agent_nodes ADD COLUMN project_limit INTEGER;
CREATE UNIQUE INDEX deleted_instance_identity ON agent_nodes(deletion_instance_id) WHERE revoked=1 AND deletion_instance_id IS NOT NULL;

DROP TRIGGER prevent_computer_registration_resurrection;
-- The transient handoff guards are installed again after migrating the schema.
DROP TRIGGER IF EXISTS protect_pending_session;
DROP TRIGGER IF EXISTS protect_pending_project;
DROP TRIGGER IF EXISTS protect_pending_project_binding;
DROP TRIGGER IF EXISTS retire_pending_agents;

INSERT INTO agent_nodes(node_id,owner_user_id,display_name,mode,status,created_at,updated_at,revoked,
    deletion_instance_id,deletion_generation,session_limit,project_limit)
SELECT node_id,owner_user_id,'','remote','disabled',0,0,
    CASE WHEN instance_id IS NULL AND session_limit IS NULL THEN 2 ELSE 1 END,
    instance_id,generation,session_limit,project_limit
FROM computer_deletions WHERE true
ON CONFLICT(node_id) DO UPDATE SET
    owner_user_id=CASE WHEN agent_nodes.owner_user_id=excluded.owner_user_id THEN excluded.owner_user_id END,
    display_name='',status='disabled',endpoint=NULL,credential_hash=NULL,credential_expires_at=NULL,
    lease_token_hash=NULL,lease_expires_at=NULL,last_heartbeat_at=NULL,health='unknown',
    created_at=0,updated_at=0,system_info=NULL,product_owner=NULL,revoked=excluded.revoked,
    deletion_instance_id=excluded.deletion_instance_id,deletion_generation=excluded.deletion_generation,
    session_limit=excluded.session_limit,project_limit=excluded.project_limit;
DROP TABLE computer_deletions;

DELETE FROM agent_bindings WHERE pending=1 AND node_id IN (SELECT node_id FROM agent_nodes WHERE revoked<>0);
UPDATE agent_bindings SET retired=1,name_key='' WHERE pending=0 AND node_id IN (SELECT node_id FROM agent_nodes WHERE revoked<>0);

CREATE TRIGGER revoke_agent_bindings AFTER UPDATE OF revoked ON agent_nodes
WHEN OLD.revoked<>1 AND NEW.revoked=1
BEGIN
    DELETE FROM agent_bindings WHERE pending=1 AND node_id=NEW.node_id;
    UPDATE agent_bindings SET retired=1,name_key='' WHERE pending=0 AND node_id=NEW.node_id;
END;
CREATE TRIGGER revoke_inserted_agent_bindings AFTER INSERT ON agent_nodes
WHEN NEW.revoked=1
BEGIN
    DELETE FROM agent_bindings WHERE pending=1 AND node_id=NEW.node_id;
    UPDATE agent_bindings SET retired=1,name_key='' WHERE pending=0 AND node_id=NEW.node_id;
END;
CREATE TRIGGER protect_revoked_computer BEFORE UPDATE ON agent_nodes
WHEN OLD.revoked<>0 AND (NEW.node_id<>OLD.node_id OR NEW.owner_user_id IS NOT OLD.owner_user_id
    OR (OLD.revoked=1 AND NEW.revoked<>1)
    OR (NEW.revoked=0 AND (NEW.credential_hash IS NOT NULL OR NEW.lease_token_hash IS NOT NULL)))
BEGIN SELECT RAISE(ABORT,'Computer registration was deleted'); END;
CREATE TRIGGER retain_revoked_computer BEFORE DELETE ON agent_nodes
WHEN OLD.revoked<>0
BEGIN SELECT RAISE(ABORT,'Computer registration was deleted'); END;
