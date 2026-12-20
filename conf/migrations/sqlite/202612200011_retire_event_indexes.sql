-- No live writer. Isolate pre-cutover data by binding, in bounded transfer batches.
CREATE TABLE session_transfers (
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

-- Unbound source data cannot be assigned to another Computer.
INSERT INTO session_transfers
SELECT e.session_id,e.history_generation,'','unbound',0,
    json_group_array(json_object('id',e.event_seq,'turn',e.turn_id,'seq',e.sequence,
        'at',e.persisted_at,'occurredAt',e.occurred_at,'payload',e.payload_json,'capture',e.execution_capture_json))
FROM agent_events e WHERE NOT EXISTS(SELECT 1 FROM sessions WHERE session_key=e.session_id)
GROUP BY e.session_id,e.history_generation;

-- Some installations have already completed the original archive repair.
CREATE TABLE IF NOT EXISTS legacy_timeline_events (
  event_seq INTEGER,session_id TEXT,turn_id TEXT,message_id TEXT,sequence INTEGER,
  event_type TEXT,payload_json TEXT,created_at_ms INTEGER
);
INSERT INTO session_transfers
SELECT session_id,0,'','archive',0,json_group_array(json_object('id',event_seq,
    'turn',turn_id,'message',message_id,'seq',sequence,'type',event_type,'payload',payload_json,'at',created_at_ms))
FROM legacy_timeline_events GROUP BY session_id;
DROP TABLE legacy_timeline_events;
DROP TRIGGER sessions_cleanup_after_delete;
DROP VIEW visible_agent_events;
DROP VIEW committed_agent_events;
DROP TABLE worker_event_projection;
DROP TABLE worker_projection_cursors;
DROP TABLE agent_active_turns;
DROP TABLE agent_events;
DROP INDEX worker_automation_wake;
ALTER TABLE worker_automation_routes RENAME TO automation_routes;
CREATE INDEX automation_wake ON automation_routes(due_at) WHERE due_at IS NOT NULL;
CREATE TRIGGER sessions_cleanup_after_delete AFTER DELETE ON sessions BEGIN
    DELETE FROM session_command_revisions WHERE session_id=OLD.session_key
      AND NOT EXISTS (SELECT 1 FROM session_event_retention r WHERE r.session_id=OLD.session_key AND r.deleted=1);
    DELETE FROM agent_command_idempotency WHERE session_id=OLD.session_key;
END;
