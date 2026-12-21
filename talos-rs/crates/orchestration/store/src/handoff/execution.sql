CREATE TABLE IF NOT EXISTS pending_handoffs(
 receipt TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
 owner TEXT NOT NULL,node TEXT NOT NULL,kind TEXT NOT NULL,resource TEXT NOT NULL,payload TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS pending_by_binding ON pending_handoffs(owner,node);
-- Preserve every ledger row, including deleted or unbound Session history. An
-- empty destination deliberately requires an operator to recover its provenance.
INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT u.user_id,coalesce(s.execution_node_id,''),'profile_usage',coalesce(u.session_id,'profile:'||u.id),
 json_object('user',coalesce(s.workspace_user_id,s.user_id,u.user_id),'rows',json_array(json_object('user_id',u.user_id,'usage_kind',u.usage_kind,'session_id',u.session_id,'turn_id',u.turn_id,'last_request_id',u.last_request_id,'model_provider',u.model_provider,'model_id',u.model_id,'input_tokens',u.input_tokens,'output_tokens',u.output_tokens,'total_tokens',u.total_tokens,'reasoning_tokens',u.reasoning_tokens,'cache_creation_input_tokens',u.cache_creation_input_tokens,'cache_read_input_tokens',u.cache_read_input_tokens,'usage_available',u.usage_available,'finalized',u.finalized,'usage_date',u.usage_date,'timezone',u.timezone,'completed_at_ms',u.completed_at_ms)))
FROM profile_turn_usage u LEFT JOIN sessions s ON s.session_key=u.session_id AND s.user_id=u.user_id;

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT s.user_id,s.execution_node_id,'execution_authority',s.session_key,
 json_object('user',coalesce(s.workspace_user_id,s.user_id),'agent',s.agent_id,'workspace',s.workspace_id,
 'generation',s.history_generation,'fork',s.fork_copied_through,'delivered',s.delivered_offset,
 'pending',json((SELECT coalesce(json_group_array(json_object('generation',r.history_generation,'offset',r.worker_offset,'turn',r.turn_id,'occurred',r.occurred_at,'purpose',r.execution_purpose,'model',r.execution_model_json,'reason',r.stop_reason,'kind',r.settlement_kind,'usage',r.usage_json,'memory',r.memory_usage_json,'warning',r.registration_warning)), '[]')
   FROM settlement_receipts r WHERE r.session_id=s.session_key)),
 'messages',json((SELECT coalesce(json_group_array(json_object('turn',m.turn_id,'messages',m.messages)), '[]')
   FROM profile_message_usage m WHERE m.session_id=s.session_key)))
FROM sessions s WHERE s.history_generation<>0 OR s.fork_copied_through<>0 OR s.delivered_offset<>0
 OR EXISTS(SELECT 1 FROM settlement_receipts r WHERE r.session_id=s.session_key)
 OR EXISTS(SELECT 1 FROM profile_message_usage m WHERE m.session_id=s.session_key);
-- A missing Session cannot authorize any Worker journal changes. Retain the
-- original receipt payload without assigning it to an unrelated Computer.
INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT '', '', 'unbound_settlement',r.session_id,
 json_object('generation',r.history_generation,'offset',r.worker_offset,'turn',r.turn_id,'occurred',r.occurred_at,
 'purpose',r.execution_purpose,'model',r.execution_model_json,'reason',r.stop_reason,
 'kind',r.settlement_kind,'usage',r.usage_json,'memory',r.memory_usage_json,'warning',r.registration_warning)
FROM settlement_receipts r WHERE NOT EXISTS(SELECT 1 FROM sessions s WHERE s.session_key=r.session_id);
