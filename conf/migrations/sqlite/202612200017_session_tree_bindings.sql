-- The Worker owns parent Turns and paths after the verified tree handoff.
DROP INDEX IF EXISTS sessions_tree_agent_path_unique;
ALTER TABLE sessions DROP COLUMN parent_session_id;
ALTER TABLE sessions DROP COLUMN parent_turn_id;
ALTER TABLE sessions DROP COLUMN agent_path;
CREATE INDEX IF NOT EXISTS sessions_tree_root_binding ON sessions(tree_root_session_id)
    WHERE tree_root_session_id IS NOT NULL;
