CREATE TRIGGER IF NOT EXISTS protect_pending_session BEFORE DELETE ON sessions
WHEN EXISTS(SELECT 1 FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource IN (OLD.session_key,OLD.tree_root_session_id))
BEGIN SELECT RAISE(ABORT,'Session handoff pending'); END;
CREATE TRIGGER IF NOT EXISTS protect_pending_project BEFORE DELETE ON projects
WHEN EXISTS(SELECT 1 FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource=OLD.project_id AND kind='project')
BEGIN SELECT RAISE(ABORT,'Project handoff pending'); END;
CREATE TRIGGER IF NOT EXISTS protect_pending_session_binding BEFORE UPDATE OF user_id,execution_node_id,workspace_id,agent_id,history_generation ON sessions
WHEN EXISTS(SELECT 1 FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource IN (OLD.session_key,OLD.tree_root_session_id))
BEGIN SELECT RAISE(ABORT,'Session handoff pending'); END;
CREATE TRIGGER IF NOT EXISTS protect_pending_project_binding BEFORE UPDATE OF user_id,execution_node_id,state ON projects
WHEN EXISTS(SELECT 1 FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource=OLD.project_id AND kind='project')
BEGIN SELECT RAISE(ABORT,'Project handoff pending'); END;
CREATE TRIGGER IF NOT EXISTS protect_pending_agent BEFORE DELETE ON agent_bindings
WHEN EXISTS(SELECT 1 FROM pending_handoffs WHERE node=OLD.node_id AND resource=OLD.agent_id AND kind='agent')
BEGIN SELECT RAISE(ABORT,'Agent handoff pending'); END;
