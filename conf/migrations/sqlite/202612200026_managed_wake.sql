-- A Worker publishes one earliest wake time when entering idle sleep.
ALTER TABLE managed_workers ADD COLUMN wake_session_id TEXT REFERENCES sessions(session_key) ON DELETE SET NULL;
ALTER TABLE managed_workers ADD COLUMN wake_due_at INTEGER;
UPDATE managed_workers AS m SET (wake_session_id,wake_due_at) = (
    SELECT r.session_id,r.due_at FROM automation_routes r JOIN sessions s ON s.session_key=r.session_id
    WHERE s.execution_node_id=m.node_id AND s.user_id=m.owner_user_id AND s.read_only=0
      AND s.tree_root_session_id IS NULL AND r.due_at IS NOT NULL
    ORDER BY r.due_at,r.session_id LIMIT 1
);
DROP TABLE automation_routes;
