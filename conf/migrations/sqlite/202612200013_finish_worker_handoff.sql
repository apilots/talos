-- A release with only Worker reads cannot discard an unfinished handoff.
CREATE TEMP TABLE handoff_check (ready INTEGER);
CREATE TEMP TRIGGER require_worker_handoff BEFORE INSERT ON handoff_check
WHEN NEW.ready = 0 BEGIN
    SELECT RAISE(ABORT, 'Complete the Worker handoff before upgrading this database');
END;
INSERT INTO handoff_check SELECT NOT EXISTS (
    SELECT 1 FROM session_transfers
    UNION ALL SELECT 1 FROM legacy_agent_details
    UNION ALL SELECT 1 FROM legacy_project_details
    UNION ALL SELECT 1 FROM sessions s
    WHERE legacy_title NOT IN ('', 'Untitled Session') OR legacy_pinned <> 0
       OR current_directory IS NOT NULL OR environment_json <> 'null'
       OR EXISTS (SELECT 1 FROM json_each(s.conf_json) WHERE value IS NOT NULL)
       OR message_count <> 0 OR latest_turn_seq <> 0
       OR EXISTS (SELECT 1 FROM json_tree(s.usage_json) WHERE atom IS NOT NULL AND atom <> 0)
       OR (s.parent_session_id IS NOT NULL AND NOT EXISTS (
           SELECT 1 FROM sessions root WHERE root.session_key=s.tree_root_session_id
             AND root.child_tree_imported=1 AND root.user_id=s.user_id
             AND root.execution_node_id=s.execution_node_id AND root.workspace_id=s.workspace_id))
    UNION ALL SELECT 1 FROM (
        SELECT session_id FROM session_goals UNION SELECT session_id FROM session_loops
    ) a WHERE NOT EXISTS (
        SELECT 1 FROM automation_routes r WHERE r.session_id=a.session_id AND r.imported=1)
);
DROP TABLE handoff_check;

DROP TABLE session_transfers;
DROP TABLE legacy_agent_details;
DROP TABLE legacy_project_details;
DROP TRIGGER sessions_automation_cleanup;
DROP TABLE session_goals;
DROP TABLE session_loops;
DELETE FROM automation_routes WHERE due_at IS NULL;
ALTER TABLE automation_routes DROP COLUMN imported;
ALTER TABLE sessions DROP COLUMN child_tree_imported;
ALTER TABLE sessions DROP COLUMN legacy_title;
ALTER TABLE sessions DROP COLUMN legacy_pinned;
ALTER TABLE sessions DROP COLUMN environment_json;
ALTER TABLE sessions DROP COLUMN conf_json;
ALTER TABLE sessions DROP COLUMN current_directory;
ALTER TABLE sessions DROP COLUMN usage_json;
ALTER TABLE sessions DROP COLUMN message_count;
ALTER TABLE sessions DROP COLUMN latest_turn_seq;
