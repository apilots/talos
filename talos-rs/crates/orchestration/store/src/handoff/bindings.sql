-- Hold only pre-cutover data. No product read ever joins this queue.
INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT p.user_id,p.execution_node_id,'project',d.project_id,
 json_object('name',d.name,'directory',d.directory,'created',d.created_at,'updated',d.updated_at)
FROM legacy_project_details d JOIN projects p USING(project_id);
DELETE FROM legacy_project_details WHERE project_id IN (SELECT resource FROM pending_handoffs WHERE kind='project');

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT user_id,node_id,'agent',agent_id,
 json_object('shape',coalesce(avatar_shape,''),'color',coalesce(avatar_color,''),'file',coalesce(avatar_file_id,''),
 'model',coalesce(model_selection_json,'null'),'revision',revision,'created',created_at,'updated',updated_at)
FROM legacy_agent_details;
DELETE FROM legacy_agent_details;

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT user_id,execution_node_id,'session',session_key,
 json_object('user',coalesce(workspace_user_id,user_id),'agent',agent_id,'workspace',workspace_id,
 'generation',history_generation,'title',legacy_title,'pinned',legacy_pinned,'directory',current_directory,
 'environment',environment_json,'conf',conf_json,'usage',usage_json,'count',message_count,'latest',latest_turn_seq,
 'created',created_at,'activity',last_activity,'project',project_id,'remote',execution_node_id<>'embedded',
 'goals', (SELECT json_group_array(json_object('id',id,'sessionId',session_id,'objective',objective,
 'objectiveRevision',objective_revision,'status',status,'pauseReason',pause_reason,'reason',reason,
 'tokenBudget',token_budget,'tokensUsed',tokens_used,'latestTurnId',latest_turn_id,
 'completionEvidence',completion_evidence,'createdAt',created_at,'updatedAt',updated_at))
 FROM session_goals WHERE session_id=s.session_key AND NOT EXISTS(SELECT 1 FROM automation_routes r WHERE r.session_id=s.session_key AND r.imported=1)),
 'loops', (SELECT json_group_array(json_object('body',json_object('id',id,'sessionId',session_id,'prompt',prompt,
 'schedule',json(CASE WHEN minutes IS NULL THEN json_object('type',schedule_type) ELSE json_object('type',schedule_type,'minutes',minutes) END),
 'configRevision',config_revision,'status',status,'stopReason',stop_reason,'reason',reason,'nextDueAt',next_due_at,
 'latestTurnId',latest_turn_id,'createdAt',created_at,'updatedAt',updated_at),
 'activation',activation_turn_id,'call',activation_call_id,'pending',pending_turn_id,'cleared',cleared_at IS NOT NULL))
 FROM session_loops WHERE session_id=s.session_key AND NOT EXISTS(SELECT 1 FROM automation_routes r WHERE r.session_id=s.session_key AND r.imported=1)))
FROM sessions s WHERE legacy_title NOT IN ('','Untitled Session') OR legacy_pinned<>0 OR current_directory IS NOT NULL
 OR last_activity<>created_at OR environment_json<>'null' OR EXISTS(SELECT 1 FROM json_each(conf_json) WHERE value IS NOT NULL)
 OR message_count<>0 OR latest_turn_seq<>0 OR EXISTS(SELECT 1 FROM json_tree(usage_json) WHERE atom IS NOT NULL AND atom<>0)
 OR EXISTS(SELECT 1 FROM session_goals WHERE session_id=s.session_key)
 OR EXISTS(SELECT 1 FROM session_loops WHERE session_id=s.session_key)
 OR EXISTS(SELECT 1 FROM session_transfers WHERE session_id=s.session_key);

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT s.user_id,t.node_id,t.kind,t.session_id,
 json_object('generation',t.generation,'agent',s.agent_id,'user',coalesce(s.workspace_user_id,s.user_id),'rows',json(t.body))
FROM session_transfers t JOIN sessions s ON s.session_key=t.session_id AND s.execution_node_id=t.node_id
 AND s.history_generation=t.generation
WHERE t.kind IN ('timeline','automation') AND t.node_id<>'' AND s.user_id<>'' ORDER BY t.session_id,t.batch;
-- No active binding can vouch for orphan or pre-journal archives. Leave these
-- for the immutable handoff guard so the transaction retains the original DB.
DELETE FROM session_transfers AS t WHERE t.kind IN ('timeline','automation') AND t.node_id<>''
 AND EXISTS(SELECT 1 FROM sessions s WHERE s.session_key=t.session_id AND s.execution_node_id=t.node_id
 AND s.history_generation=t.generation AND s.user_id<>'');
DELETE FROM session_goals WHERE session_id IN (SELECT session_key FROM sessions);
DELETE FROM session_loops WHERE session_id IN (SELECT session_key FROM sessions);
UPDATE sessions SET legacy_title='',legacy_pinned=0,current_directory=NULL,environment_json='null',
 conf_json='{}',usage_json='{}',message_count=0,latest_turn_seq=0,child_tree_imported=1;
