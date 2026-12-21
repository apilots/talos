CREATE INDEX IF NOT EXISTS blocked_session_handoffs ON pending_handoffs(resource,owner,node)
 WHERE kind='blocked_timeline';
DROP TRIGGER IF EXISTS protect_pending_session;
CREATE TRIGGER protect_pending_session BEFORE DELETE ON sessions
BEGIN
 DELETE FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource=OLD.session_key AND kind NOT IN ('project','agent')
   AND EXISTS(SELECT 1 FROM agent_nodes WHERE revoked<>0 AND node_id=OLD.execution_node_id AND owner_user_id=OLD.user_id);
 SELECT RAISE(ABORT,'Session handoff pending') WHERE EXISTS(
   SELECT 1 FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource IN (OLD.session_key,OLD.tree_root_session_id) AND kind NOT IN ('project','agent')
     AND NOT EXISTS(SELECT 1 FROM agent_nodes WHERE revoked<>0 AND node_id=OLD.execution_node_id AND owner_user_id=OLD.user_id));
END;
DROP TRIGGER IF EXISTS protect_pending_project;
CREATE TRIGGER protect_pending_project BEFORE DELETE ON projects
BEGIN
 DELETE FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource=OLD.project_id AND kind ='project'
   AND EXISTS(SELECT 1 FROM agent_nodes WHERE revoked<>0 AND node_id=OLD.execution_node_id AND owner_user_id=OLD.user_id);
 SELECT RAISE(ABORT,'Project handoff pending') WHERE EXISTS(
   SELECT 1 FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource=OLD.project_id AND kind ='project');
END;
CREATE TRIGGER IF NOT EXISTS protect_pending_session_binding BEFORE UPDATE OF user_id,execution_node_id,workspace_id,agent_id,history_generation ON sessions
WHEN EXISTS(SELECT 1 FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource IN (OLD.session_key,OLD.tree_root_session_id))
BEGIN SELECT RAISE(ABORT,'Session handoff pending'); END;
DROP TRIGGER IF EXISTS protect_pending_project_binding;
CREATE TRIGGER protect_pending_project_binding BEFORE UPDATE OF user_id,execution_node_id,state ON projects
WHEN EXISTS(SELECT 1 FROM pending_handoffs WHERE owner=OLD.user_id AND node=OLD.execution_node_id AND resource=OLD.project_id AND kind='project')
 AND NOT (NEW.state='retiring' AND OLD.user_id=NEW.user_id AND OLD.execution_node_id=NEW.execution_node_id
   AND EXISTS(SELECT 1 FROM agent_nodes WHERE revoked<>0 AND node_id=OLD.execution_node_id AND owner_user_id=OLD.user_id))
BEGIN SELECT RAISE(ABORT,'Project handoff pending'); END;
-- No agent inventory can be delivered after permanent registration revocation.
CREATE TRIGGER IF NOT EXISTS retire_pending_agents AFTER INSERT ON agent_nodes
WHEN NEW.revoked<>0
BEGIN
 DELETE FROM pending_handoffs WHERE owner=NEW.owner_user_id AND node=NEW.node_id AND kind='agent';
END;
CREATE TRIGGER IF NOT EXISTS retire_updated_pending_agents AFTER UPDATE OF revoked ON agent_nodes
WHEN OLD.revoked=0 AND NEW.revoked<>0
BEGIN
 DELETE FROM pending_handoffs WHERE owner=NEW.owner_user_id AND node=NEW.node_id AND kind='agent';
END;
CREATE TRIGGER IF NOT EXISTS protect_pending_agent BEFORE DELETE ON agent_bindings
WHEN OLD.pending=0 AND EXISTS(SELECT 1 FROM pending_handoffs WHERE node=OLD.node_id AND resource=OLD.agent_id AND kind='agent')
BEGIN SELECT RAISE(ABORT,'Agent handoff pending'); END;
