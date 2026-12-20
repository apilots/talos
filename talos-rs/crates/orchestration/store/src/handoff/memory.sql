INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT user_id,execution_node_id,'memory',session_key,json_object('generation',history_generation,
 'user',coalesce(workspace_user_id,user_id),'agent',agent_id,'memory',memory_processed_until_event_seq)
FROM sessions WHERE memory_processed_until_event_seq<>0;
UPDATE sessions SET memory_processed_until_event_seq=0 WHERE memory_processed_until_event_seq<>0;
