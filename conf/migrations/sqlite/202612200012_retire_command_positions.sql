-- Idempotency is keyed by the command and request identity alone.
DROP TRIGGER sessions_cleanup_after_delete;
DROP TABLE session_command_revisions;
ALTER TABLE agent_command_idempotency DROP COLUMN committed_event_seq;
DROP VIEW visible_sync_event_map;
DROP TABLE sync_event_map;
DROP TRIGGER sessions_skip_retained_generation;
DROP TABLE session_event_retention;
CREATE TRIGGER sessions_cleanup_after_delete AFTER DELETE ON sessions BEGIN
    DELETE FROM agent_command_idempotency WHERE session_id=OLD.session_key;
END;
