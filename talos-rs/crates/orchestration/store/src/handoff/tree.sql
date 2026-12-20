-- A malformed relationship must never be silently discarded or reassigned.
CREATE TEMP TABLE validate_tree (valid INTEGER CHECK(valid=1));
INSERT INTO validate_tree SELECT NOT EXISTS(
 SELECT 1 FROM sessions c LEFT JOIN sessions r ON r.session_key=c.tree_root_session_id
 WHERE (c.parent_session_id IS NOT NULL OR c.tree_root_session_id IS NOT NULL OR c.agent_path IS NOT NULL OR c.parent_turn_id IS NOT NULL)
 AND (r.session_key IS NULL OR r.tree_root_session_id IS NOT NULL OR c.parent_session_id IS NULL
   OR c.parent_turn_id IS NULL OR c.agent_path IS NULL OR c.user_id<>r.user_id
   OR c.execution_node_id<>r.execution_node_id OR c.workspace_id<>r.workspace_id
   OR coalesce(c.workspace_user_id,c.user_id)<>coalesce(r.workspace_user_id,r.user_id)));
DROP TABLE validate_tree;

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT r.user_id,r.execution_node_id,'tree',r.session_key,
 json_object('agent',r.agent_id,'user',coalesce(r.workspace_user_id,r.user_id),'workspace',r.workspace_id,
 'remote',r.execution_node_id<>'embedded','children',json_group_array(json_object(
 'id',c.session_key,'agent',c.agent_id,'path',c.agent_path,'parent',c.parent_session_id,
 'turn',c.parent_turn_id,'created',c.created_at,'activity',c.last_activity)))
FROM sessions r JOIN sessions c ON c.tree_root_session_id=r.session_key AND c.session_key<>r.session_key
GROUP BY r.session_key;
