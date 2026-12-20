DROP INDEX sessions_owner_node_activity;
ALTER TABLE sessions DROP COLUMN last_activity;

CREATE INDEX sessions_owner_node_created
    ON sessions(user_id, execution_node_id, created_at DESC, session_key);
CREATE INDEX sessions_project ON sessions(project_id);
CREATE INDEX sessions_worker_scan ON sessions(created_at DESC, session_key)
    WHERE execution_architecture = 'worker';
