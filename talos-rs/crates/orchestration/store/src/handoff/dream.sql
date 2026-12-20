INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT s.user_id,s.execution_node_id,'dream',s.session_key,json_object('generation',s.history_generation,
 'user',coalesce(s.workspace_user_id,s.user_id),'agent',s.agent_id,'ready',s.dream_ready_offset,
 'offset',d.formation_offset,'covered',d.covered_until_source_seq)
FROM sessions s LEFT JOIN session_dream_cursors d ON d.session_id=s.session_key AND d.generation=s.history_generation
WHERE s.dream_ready_offset>0 OR d.session_id IS NOT NULL;

-- A sleeping owner predating Worker wake hints must get one opportunity to
-- collect its pending work. Explicitly stopped instances stay stopped.
INSERT INTO automation_routes(session_id,due_at)
SELECT min(coalesce(s.tree_root_session_id,s.session_key)),0
FROM managed_workers m JOIN sessions s ON s.execution_node_id=m.node_id AND s.user_id=m.owner_user_id
LEFT JOIN session_dream_cursors d ON d.session_id=s.session_key AND d.generation=s.history_generation
WHERE m.desired='idle_sleep' AND s.execution_architecture='worker'
 AND s.dream_ready_offset>coalesce(d.covered_until_source_seq,0)
GROUP BY m.node_id ON CONFLICT(session_id) DO UPDATE SET due_at=0;
