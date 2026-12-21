-- One atomic cutover from the last released Server schema. Export original
-- rows before retiring the sources. Only unacknowledged handoffs survive.
CREATE TABLE IF NOT EXISTS legacy_timeline_events (
    event_seq INTEGER, session_id TEXT, turn_id TEXT, message_id TEXT, sequence INTEGER,
    event_type TEXT, payload_json TEXT, created_at_ms INTEGER
);
CREATE TEMP TABLE verify_history (ready INTEGER);
CREATE TEMP TRIGGER require_history BEFORE INSERT ON verify_history BEGIN
    SELECT RAISE(ABORT,'legacy archive requires repair') WHERE EXISTS(SELECT 1 FROM legacy_timeline_events);
    SELECT RAISE(ABORT,'missing historical Session binding') WHERE EXISTS(
        SELECT 1 FROM agent_events e WHERE NOT EXISTS(SELECT 1 FROM sessions WHERE session_key=e.session_id));
END;
INSERT INTO verify_history VALUES(1);
DROP TABLE verify_history;
DROP TABLE legacy_timeline_events;

CREATE TABLE IF NOT EXISTS pending_handoffs(
 receipt TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
 owner TEXT NOT NULL,node TEXT NOT NULL,kind TEXT NOT NULL,resource TEXT NOT NULL,payload TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS pending_by_binding ON pending_handoffs(owner,node);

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

-- No live writer. Isolate pre-cutover data by binding, in bounded transfer batches.
CREATE TEMP TABLE session_transfers (
    session_id TEXT NOT NULL, generation INTEGER NOT NULL, node_id TEXT NOT NULL,
    kind TEXT NOT NULL, batch INTEGER NOT NULL, body TEXT NOT NULL,
    PRIMARY KEY(session_id,generation,node_id,kind,batch)
);
INSERT INTO session_transfers
SELECT session_id, history_generation, node_id, 'timeline', page, json_group_array(json(item))
FROM (
    SELECT e.session_id,e.history_generation,s.execution_node_id AS node_id,
      (row_number() OVER (PARTITION BY e.session_id ORDER BY e.event_seq)-1)/128 AS page,
      json_object('id',e.event_seq,'turn',e.turn_id,'seq',e.sequence,'at',e.persisted_at,
          'offset',p.worker_offset,'notice',CASE WHEN e.sequence IS NULL THEN
              json_object('identity',json_object('sessionId',e.session_id,'turnId',e.turn_id),
                  'occurredAt',e.occurred_at,'notice',json(e.payload_json)) END,
          'unmapped',CASE WHEN e.sequence IS NOT NULL AND p.worker_offset IS NULL
              THEN json_object('payload',e.payload_json,'capture',e.execution_capture_json,
                               'occurredAt',e.occurred_at) END) AS item
    FROM visible_agent_events e JOIN sessions s ON s.session_key=e.session_id
    LEFT JOIN worker_event_projection p ON p.session_id=e.session_id
        AND p.history_generation=e.history_generation AND p.product_event_seq=e.event_seq
    ORDER BY e.event_seq
) GROUP BY session_id,history_generation,node_id,page;

INSERT INTO session_transfers
SELECT e.session_id,e.history_generation,s.execution_node_id,'automation',0,
    json_group_array(json_object('turn',e.turn_id,'origin',e.automation_origin_json,
      'message',e.automation_input_message_id,'tokens',e.automation_accounted_tokens,
      'decision',e.automation_loop_decision_json))
FROM visible_agent_events e JOIN sessions s ON s.session_key=e.session_id
WHERE e.sequence=1 AND e.automation_origin_json IS NOT NULL
  AND NOT EXISTS (SELECT 1 FROM worker_automation_routes WHERE session_id=e.session_id AND imported=1)
  AND (EXISTS(SELECT 1 FROM session_loops l WHERE l.session_id=e.session_id AND l.pending_turn_id=e.turn_id)
    OR EXISTS(SELECT 1 FROM session_goals g WHERE g.session_id=e.session_id AND g.latest_turn_id=e.turn_id)
    OR EXISTS(SELECT 1 FROM agent_active_turns a WHERE a.session_id=e.session_id AND a.turn_id=e.turn_id))
GROUP BY e.session_id;

-- Hold only pre-cutover data. No product read ever joins this queue.
INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT p.user_id,p.execution_node_id,'project',p.project_id,
 json_object('name',p.name,'directory',p.directory,'created',p.created_at,'updated',p.updated_at)
FROM projects p;

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT user_id,node_id,'agent',agent_id,
 json_object('shape',coalesce(avatar_shape,''),'color',coalesce(avatar_color,''),'file',coalesce(avatar_file_id,''),
 'model',coalesce(model_selection_json,'null'),'revision',revision,'created',created_at,'updated',updated_at)
FROM agents;

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT user_id,execution_node_id,'session',session_key,
 json_object('user',coalesce(workspace_user_id,user_id),'agent',agent_id,'workspace',workspace_id,
 'generation',history_generation,'title',title,'pinned',pinned,'directory',current_directory,
 'environment',environment_json,'conf',conf_json,'usage',usage_json,'count',message_count,'latest',latest_turn_seq,
 'created',created_at,'activity',last_activity,'project',project_id,'remote',execution_node_id<>'embedded',
 'goals', (SELECT json_group_array(json_object('id',id,'sessionId',session_id,'objective',objective,
 'objectiveRevision',objective_revision,'status',status,'pauseReason',pause_reason,'reason',reason,
 'tokenBudget',token_budget,'tokensUsed',tokens_used,'latestTurnId',latest_turn_id,
 'completionEvidence',completion_evidence,'createdAt',created_at,'updatedAt',updated_at))
 FROM session_goals WHERE session_id=s.session_key AND NOT EXISTS(SELECT 1 FROM worker_automation_routes r WHERE r.session_id=s.session_key AND r.imported=1)),
 'loops', (SELECT json_group_array(json_object('body',json_object('id',id,'sessionId',session_id,'prompt',prompt,
 'schedule',json(CASE WHEN minutes IS NULL THEN json_object('type',schedule_type) ELSE json_object('type',schedule_type,'minutes',minutes) END),
 'configRevision',config_revision,'status',status,'stopReason',stop_reason,'reason',reason,'nextDueAt',next_due_at,
 'latestTurnId',latest_turn_id,'createdAt',created_at,'updatedAt',updated_at),
 'activation',activation_turn_id,'call',activation_call_id,'pending',pending_turn_id,'cleared',cleared_at IS NOT NULL))
 FROM session_loops WHERE session_id=s.session_key AND NOT EXISTS(SELECT 1 FROM worker_automation_routes r WHERE r.session_id=s.session_key AND r.imported=1)))
FROM sessions s WHERE title NOT IN ('','Untitled Session') OR pinned<>0 OR current_directory IS NOT NULL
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

CREATE TEMP TABLE verify_transfers (valid INTEGER CHECK(valid=1));
INSERT INTO verify_transfers SELECT NOT EXISTS (
    SELECT 1 FROM session_transfers t WHERE NOT EXISTS (
        SELECT 1 FROM sessions s WHERE s.session_key=t.session_id AND s.execution_node_id=t.node_id
        AND s.history_generation=t.generation AND s.user_id<>'' AND t.node_id<>'')
    UNION ALL SELECT 1 FROM (SELECT session_id FROM session_goals UNION SELECT session_id FROM session_loops) a
        WHERE NOT EXISTS (SELECT 1 FROM sessions s WHERE s.session_key=a.session_id)
        AND NOT EXISTS (SELECT 1 FROM worker_automation_routes r WHERE r.session_id=a.session_id AND r.imported=1)
);
DROP TABLE verify_transfers;
DROP TABLE session_transfers;

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT user_id,execution_node_id,'memory',session_key,json_object('generation',history_generation,
 'user',coalesce(workspace_user_id,user_id),'agent',agent_id,'memory',memory_processed_until_event_seq)
FROM sessions WHERE memory_processed_until_event_seq<>0;

-- Compute progress from the original journal cursor without adding replica columns.
CREATE TEMP VIEW session_progress AS
SELECT s.*, coalesce((SELECT worker_offset FROM worker_projection_cursors c
    WHERE c.session_id=s.session_key AND c.history_generation=s.history_generation
      AND c.execution_node_id=s.execution_node_id),0) AS delivered_offset,
    coalesce((SELECT max(worker_offset) FROM worker_event_projection p
    WHERE p.session_id=s.session_key AND p.history_generation=s.history_generation
      AND json_extract(p.settlement_json,'$.type')='finished' AND json_extract(p.execution_purpose,'$')='turn'
      AND (s.history_generation>0 OR p.worker_offset>s.fork_copied_through)),0) AS dream_ready_offset
FROM sessions s;

INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT s.user_id,s.execution_node_id,'dream',s.session_key,json_object('generation',s.history_generation,
 'user',coalesce(s.workspace_user_id,s.user_id),'agent',s.agent_id,'ready',s.dream_ready_offset,
 'offset',d.formation_offset,'covered',d.covered_until_source_seq)
FROM session_progress s LEFT JOIN session_dream_cursors d ON d.session_id=s.session_key AND d.generation=s.history_generation
WHERE s.dream_ready_offset>0 OR d.session_id IS NOT NULL;

-- A sleeping owner predating Worker wake hints must get one opportunity to
-- collect its pending work. Explicitly stopped instances stay stopped.
INSERT INTO worker_automation_routes(session_id,due_at)
SELECT min(coalesce(s.tree_root_session_id,s.session_key)),0
FROM managed_workers m JOIN session_progress s ON s.execution_node_id=m.node_id AND s.user_id=m.owner_user_id
LEFT JOIN session_dream_cursors d ON d.session_id=s.session_key AND d.generation=s.history_generation
WHERE m.desired='idle_sleep' AND s.execution_architecture='worker'
 AND s.dream_ready_offset>coalesce(d.covered_until_source_seq,0)
GROUP BY m.node_id ON CONFLICT(session_id) DO UPDATE SET due_at=0;

CREATE TEMP TABLE outstanding_settlements AS
SELECT p.session_id, p.history_generation, p.worker_offset, e.turn_id, e.occurred_at,
       p.execution_purpose,
       (SELECT first.execution_model_json
        FROM worker_event_projection first
        JOIN visible_agent_events input ON input.event_seq=first.product_event_seq
        WHERE first.session_id=p.session_id AND first.history_generation=p.history_generation
          AND input.turn_id=e.turn_id
          AND first.execution_model_json IS NOT NULL AND first.execution_model_json <> 'null'
        ORDER BY first.worker_offset LIMIT 1) AS execution_model_json,
       json_extract(e.payload_json,'$.data.stopReason') AS stop_reason,
       json_extract(p.settlement_json,'$.type') AS settlement_kind,
       json_extract(p.settlement_json,'$.metrics.usage') AS usage_json,
       coalesce(json_extract(p.settlement_json,'$.memory_usage'),json_extract(p.settlement_json,'$.memoryUsage')) AS memory_usage_json,
       coalesce(p.settlement_json -> '$.missing_registration',p.settlement_json -> '$.missingRegistration') AS registration_warning
FROM worker_event_projection p
JOIN visible_agent_events e ON e.event_seq=p.product_event_seq
WHERE json_extract(p.settlement_json,'$.type') IS NOT NULL AND p.settlement_applied_at IS NULL;

CREATE INDEX outstanding_by_session ON outstanding_settlements(session_id);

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
   FROM outstanding_settlements r WHERE r.session_id=s.session_key)),
 'messages',json(CASE WHEN s.message_count>0 THEN
    json_array(json_object('turn','','messages',s.message_count)) ELSE '[]' END))
FROM session_progress s WHERE s.history_generation<>0 OR s.fork_copied_through<>0 OR s.delivered_offset<>0
 OR s.message_count>0 OR EXISTS(SELECT 1 FROM outstanding_settlements r WHERE r.session_id=s.session_key);
-- A missing Session cannot authorize any Worker journal changes. Retain the
-- original receipt payload without assigning it to an unrelated Computer.
INSERT INTO pending_handoffs(owner,node,kind,resource,payload)
SELECT '', '', 'unbound_settlement',r.session_id,
 json_object('generation',r.history_generation,'offset',r.worker_offset,'turn',r.turn_id,'occurred',r.occurred_at,
 'purpose',r.execution_purpose,'model',r.execution_model_json,'reason',r.stop_reason,
 'kind',r.settlement_kind,'usage',r.usage_json,'memory',r.memory_usage_json,'warning',r.registration_warning)
FROM outstanding_settlements r WHERE NOT EXISTS(SELECT 1 FROM sessions s WHERE s.session_key=r.session_id);

DROP VIEW session_progress;
DROP TABLE outstanding_settlements;
DROP TABLE profile_turn_usage;
DROP TABLE automation_native_job_controls;
DROP TABLE agents;

DROP TABLE IF EXISTS worker_projection_rebuild_events;
DROP TABLE IF EXISTS worker_projection_rebuilds;

DROP TRIGGER sessions_cleanup_after_delete;
DROP VIEW visible_agent_events;
DROP VIEW committed_agent_events;
DROP TABLE worker_event_projection;
DROP TABLE worker_projection_cursors;
DROP TABLE agent_active_turns;
DROP TABLE agent_events;

DROP TABLE session_command_revisions;
DROP TABLE agent_command_idempotency;
DROP VIEW visible_sync_event_map;
DROP TABLE sync_event_map;
DROP TRIGGER sessions_skip_retained_generation;
DROP TABLE session_event_retention;

-- The retired replica pipeline has no runtime readers or writers.
-- Retain host identity, account consent and bindings independently of replica content.
-- Do not discard unsent changes or interrupted imports and captures.
CREATE TEMP TABLE sync_retirement_check (ready INTEGER NOT NULL);
CREATE TEMP TRIGGER require_sync_retirement_ready BEFORE INSERT ON sync_retirement_check
WHEN NEW.ready = 0 BEGIN
    SELECT RAISE(ABORT, 'Finish pending synchronization before retiring replica details');
END;
INSERT INTO sync_retirement_check SELECT NOT EXISTS (
    SELECT 1 FROM sync_outbox
    UNION ALL SELECT 1 FROM sync_import_stages WHERE published = 0
    UNION ALL SELECT 1 FROM sync_capture_batches WHERE state = 'staged'
    UNION ALL SELECT 1 FROM sync_snapshots WHERE state = 'staged'
);
DROP TABLE sync_retirement_check;

DROP VIEW visible_sync_outbox;
DROP TABLE sync_outbox;
DROP TABLE sync_documents;
DROP TABLE sync_resource_capture;
DROP TABLE sync_import_stages;
DROP TABLE sync_snapshot_chunks;
DROP TABLE sync_snapshots;
DROP TABLE sync_capture_batches;
DROP TABLE resource_revisions;

DROP TRIGGER sessions_automation_cleanup;
DROP TABLE session_goals;
DROP TABLE session_loops;

ALTER TABLE sessions DROP COLUMN child_tree_imported;
ALTER TABLE sessions DROP COLUMN title;
ALTER TABLE sessions DROP COLUMN pinned;
ALTER TABLE sessions DROP COLUMN environment_json;
ALTER TABLE sessions DROP COLUMN conf_json;
ALTER TABLE sessions DROP COLUMN current_directory;
ALTER TABLE sessions DROP COLUMN usage_json;
ALTER TABLE sessions DROP COLUMN message_count;
ALTER TABLE sessions DROP COLUMN latest_turn_seq;

DROP TABLE session_dream_cursors;
ALTER TABLE sessions DROP COLUMN memory_processed_until_event_seq;
ALTER TABLE sessions DROP COLUMN history_generation;
ALTER TABLE sessions DROP COLUMN fork_copied_through;

-- The Worker owns parent Turns and paths after the verified tree handoff.
DROP INDEX IF EXISTS sessions_tree_agent_path_unique;
ALTER TABLE sessions DROP COLUMN parent_session_id;
ALTER TABLE sessions DROP COLUMN parent_turn_id;
ALTER TABLE sessions DROP COLUMN agent_path;
CREATE INDEX IF NOT EXISTS sessions_tree_root_binding ON sessions(tree_root_session_id)
    WHERE tree_root_session_id IS NOT NULL;

DROP INDEX sessions_owner_node_activity;
ALTER TABLE sessions DROP COLUMN last_activity;

CREATE INDEX sessions_owner_node_created
    ON sessions(user_id, execution_node_id, created_at DESC, session_key);
CREATE INDEX sessions_project ON sessions(project_id);

ALTER TABLE sessions DROP COLUMN channel_id;
ALTER TABLE sessions DROP COLUMN thread_id;

-- Sync replicas retain local read-only visibility; live Sessions all run on Worker.

ALTER TABLE sessions ADD COLUMN read_only INTEGER NOT NULL DEFAULT 0 CHECK (read_only IN (0, 1));
UPDATE sessions SET read_only=1 WHERE execution_architecture <> 'worker';
ALTER TABLE sessions DROP COLUMN execution_architecture;
CREATE INDEX sessions_executable_scan ON sessions(created_at DESC, session_key) WHERE read_only=0;

-- A Worker publishes one earliest wake time when entering idle sleep.
ALTER TABLE managed_workers ADD COLUMN wake_session_id TEXT REFERENCES sessions(session_key) ON DELETE SET NULL;
ALTER TABLE managed_workers ADD COLUMN wake_due_at INTEGER;
UPDATE managed_workers AS m SET (wake_session_id,wake_due_at) = (
    SELECT r.session_id,r.due_at FROM worker_automation_routes r JOIN sessions s ON s.session_key=r.session_id
    WHERE s.execution_node_id=m.node_id AND s.user_id=m.owner_user_id AND s.read_only=0
      AND s.tree_root_session_id IS NULL AND r.due_at IS NOT NULL
    ORDER BY r.due_at,r.session_id LIMIT 1
);
DROP TABLE worker_automation_routes;

DROP INDEX projects_owner_node_directory;
ALTER TABLE projects DROP COLUMN directory;
ALTER TABLE projects DROP COLUMN name;
ALTER TABLE projects DROP COLUMN created_at;
ALTER TABLE projects DROP COLUMN updated_at;
ALTER TABLE projects ADD COLUMN state TEXT NOT NULL DEFAULT 'active'
    CHECK (state IN ('pending','active','retiring'));
CREATE INDEX projects_owner_node ON projects(user_id,execution_node_id);

-- Keep the observed Agent binding and uncertain name claims in the same table.
-- An Agent may temporarily hold several names while a Worker write is unresolved.
CREATE TABLE agent_bindings (
    node_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    conversation_session_id TEXT,
    name_key TEXT NOT NULL,
    system INTEGER NOT NULL CHECK (system IN (0, 1)),
    retired INTEGER NOT NULL CHECK (retired IN (0, 1)),
    created_at INTEGER NOT NULL,
    pending INTEGER NOT NULL DEFAULT 0 CHECK (pending IN (0, 1)),
    lease_token_hash BLOB,
    CHECK (pending = 0 OR (conversation_session_id IS NULL AND system = 0 AND retired = 0))
);
INSERT INTO agent_bindings(node_id, agent_id, conversation_session_id, name_key, system, retired, created_at)
SELECT node_id, agent_id, conversation_session_id,
       CASE WHEN system OR retired THEN '' ELSE lower(trim(name)) END,
       system, retired, created_at
FROM agent_definition_observations;
INSERT INTO agent_bindings(node_id, agent_id, name_key, system, retired, created_at, pending, lease_token_hash)
SELECT node_id, agent_id, name_key, 0, 0, 0, 1, lease_token_hash
FROM agent_name_reservations;
DROP TABLE agent_definition_observations;
DROP TABLE agent_name_reservations;
CREATE UNIQUE INDEX agent_binding_identity ON agent_bindings(node_id, agent_id)
    WHERE pending = 0;
CREATE UNIQUE INDEX pending_agent_binding_names ON agent_bindings(node_id, agent_id, name_key)
    WHERE pending = 1;
CREATE INDEX active_agent_binding_names ON agent_bindings(name_key)
    WHERE retired = 0 AND system = 0;

CREATE TEMP TABLE unique_claims (
    owner_scoped INTEGER, domain TEXT, name_key TEXT,
    PRIMARY KEY (owner_scoped, domain, name_key)
);
INSERT INTO unique_claims
SELECT n.owner_user_id IS NOT NULL, coalesce(n.owner_user_id, n.node_id), c.name_key
FROM (
    SELECT node_id, agent_id, name_key FROM agent_bindings WHERE retired=0 AND system=0
    GROUP BY node_id,agent_id,name_key
) c JOIN agent_nodes n USING(node_id);
DROP TABLE unique_claims;

-- Keep revoked identities separate from live, credential-bearing registrations.
ALTER TABLE computer_deletions ADD COLUMN instance_id TEXT;
ALTER TABLE computer_deletions ADD COLUMN generation INTEGER;


INSERT INTO computer_deletions(node_id,owner_user_id,deleted_at,instance_id,generation)
SELECT node_id,owner_user_id,0,instance_id,generation FROM managed_worker_deletions WHERE true
ON CONFLICT(node_id) DO UPDATE SET instance_id=excluded.instance_id,generation=excluded.generation,
    owner_user_id=CASE WHEN owner_user_id=excluded.owner_user_id THEN owner_user_id END;
DROP TABLE managed_worker_deletions;

-- NULL means no local retirement. Negative bounds mark completed retirement.
ALTER TABLE computer_deletions ADD COLUMN session_limit INTEGER;
ALTER TABLE computer_deletions ADD COLUMN project_limit INTEGER;
INSERT INTO computer_deletions(node_id,owner_user_id,deleted_at,session_limit,project_limit)
SELECT r.node_id,r.owner_user_id,0,
    CASE WHEN r.finalized THEN -1 ELSE coalesce(max(s.id),0) END,
    CASE WHEN r.finalized THEN -1 ELSE coalesce(max(p.id),0) END
FROM local_computer_retirements r
LEFT JOIN local_computer_retirement_resources b ON b.node_id=r.node_id
LEFT JOIN sessions s ON b.kind='session' AND b.resource_id=s.session_key AND s.user_id=r.owner_user_id
LEFT JOIN projects p ON b.kind='project' AND b.resource_id=p.project_id AND p.user_id=r.owner_user_id
GROUP BY r.node_id,r.owner_user_id
ON CONFLICT(node_id) DO UPDATE SET session_limit=excluded.session_limit,project_limit=excluded.project_limit,
    owner_user_id=CASE WHEN owner_user_id=excluded.owner_user_id THEN owner_user_id END;
DROP TABLE local_computer_retirement_resources;
DROP TABLE local_computer_retirements;

-- Retain revoked Computer identities in the registration table itself.
-- 0 is live, 1 is an authoritative revocation, and 2 is a legacy Sync-only marker
-- that a fresh owner-authenticated Server directory may supersede.
ALTER TABLE agent_nodes ADD COLUMN revoked INTEGER NOT NULL DEFAULT 0
    CHECK(revoked IN (0,1,2) AND (revoked=0 OR (
        mode='remote' AND status='disabled' AND display_name='' AND endpoint IS NULL
        AND credential_hash IS NULL AND credential_expires_at IS NULL
        AND lease_token_hash IS NULL AND lease_expires_at IS NULL AND last_heartbeat_at IS NULL
        AND health='unknown' AND system_info IS NULL AND product_owner IS NULL
        AND created_at=0 AND updated_at=0)));
ALTER TABLE agent_nodes ADD COLUMN deletion_instance_id TEXT;
ALTER TABLE agent_nodes ADD COLUMN deletion_generation INTEGER;
ALTER TABLE agent_nodes ADD COLUMN session_limit INTEGER;
ALTER TABLE agent_nodes ADD COLUMN project_limit INTEGER;
CREATE UNIQUE INDEX deleted_instance_identity ON agent_nodes(deletion_instance_id) WHERE revoked=1 AND deletion_instance_id IS NOT NULL;

DROP TRIGGER prevent_computer_registration_resurrection;
INSERT INTO agent_nodes(node_id,owner_user_id,display_name,mode,status,created_at,updated_at,revoked,
    deletion_instance_id,deletion_generation,session_limit,project_limit)
SELECT node_id,owner_user_id,'','remote','disabled',0,0,
    CASE WHEN instance_id IS NULL AND session_limit IS NULL THEN 2 ELSE 1 END,
    instance_id,generation,session_limit,project_limit
FROM computer_deletions WHERE true
ON CONFLICT(node_id) DO UPDATE SET
    owner_user_id=CASE WHEN agent_nodes.owner_user_id=excluded.owner_user_id THEN excluded.owner_user_id END,
    display_name='',status='disabled',endpoint=NULL,credential_hash=NULL,credential_expires_at=NULL,
    lease_token_hash=NULL,lease_expires_at=NULL,last_heartbeat_at=NULL,health='unknown',
    created_at=0,updated_at=0,system_info=NULL,product_owner=NULL,revoked=excluded.revoked,
    deletion_instance_id=excluded.deletion_instance_id,deletion_generation=excluded.deletion_generation,
    session_limit=excluded.session_limit,project_limit=excluded.project_limit;
DROP TABLE computer_deletions;

DELETE FROM agent_bindings WHERE pending=1 AND node_id IN (SELECT node_id FROM agent_nodes WHERE revoked<>0);
UPDATE agent_bindings SET retired=1,name_key='' WHERE pending=0 AND node_id IN (SELECT node_id FROM agent_nodes WHERE revoked<>0);

CREATE TRIGGER revoke_agent_bindings AFTER UPDATE OF revoked ON agent_nodes
WHEN OLD.revoked<>1 AND NEW.revoked=1
BEGIN
    DELETE FROM agent_bindings WHERE pending=1 AND node_id=NEW.node_id;
    UPDATE agent_bindings SET retired=1,name_key='' WHERE pending=0 AND node_id=NEW.node_id;
END;
CREATE TRIGGER revoke_inserted_agent_bindings AFTER INSERT ON agent_nodes
WHEN NEW.revoked=1
BEGIN
    DELETE FROM agent_bindings WHERE pending=1 AND node_id=NEW.node_id;
    UPDATE agent_bindings SET retired=1,name_key='' WHERE pending=0 AND node_id=NEW.node_id;
END;
CREATE TRIGGER protect_revoked_computer BEFORE UPDATE ON agent_nodes
WHEN OLD.revoked<>0 AND (NEW.node_id<>OLD.node_id OR NEW.owner_user_id IS NOT OLD.owner_user_id
    OR (OLD.revoked=1 AND NEW.revoked<>1)
    OR (NEW.revoked=0 AND (NEW.credential_hash IS NOT NULL OR NEW.lease_token_hash IS NOT NULL)))
BEGIN SELECT RAISE(ABORT,'Computer registration was deleted'); END;
CREATE TRIGGER retain_revoked_computer BEFORE DELETE ON agent_nodes
WHEN OLD.revoked<>0
BEGIN SELECT RAISE(ABORT,'Computer registration was deleted'); END;
