CREATE TABLE settlement_receipts (
    session_id TEXT NOT NULL,
    history_generation INTEGER NOT NULL,
    worker_offset INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    occurred_at INTEGER NOT NULL,
    execution_purpose TEXT NOT NULL,
    execution_model_json TEXT,
    stop_reason TEXT,
    settlement_kind TEXT NOT NULL,
    usage_json TEXT NOT NULL,
    memory_usage_json TEXT,
    registration_warning TEXT,
    PRIMARY KEY (session_id, history_generation, worker_offset)
);
-- Preserve the first non-null model of the Turn, including the original input.
-- Only unacknowledged receipts need transfer.
INSERT INTO settlement_receipts (
    session_id, history_generation, worker_offset, turn_id, occurred_at,
    execution_purpose, execution_model_json, stop_reason, settlement_kind,
    usage_json, memory_usage_json, registration_warning
)
SELECT p.session_id, p.history_generation, p.worker_offset, e.turn_id, e.occurred_at,
       p.execution_purpose,
       (SELECT first.execution_model_json
        FROM worker_event_projection first
        JOIN visible_agent_events input ON input.event_seq=first.product_event_seq
        WHERE first.session_id=p.session_id AND first.history_generation=p.history_generation
          AND input.turn_id=e.turn_id
          AND first.execution_model_json IS NOT NULL AND first.execution_model_json <> 'null'
        ORDER BY first.worker_offset LIMIT 1),
       json_extract(e.payload_json,'$.data.stopReason'),
       p.settlement_kind, p.usage_json, p.memory_usage_json, p.registration_warning
FROM worker_event_projection p
JOIN visible_agent_events e ON e.event_seq=p.product_event_seq
WHERE p.settlement_kind IS NOT NULL AND p.settlement_applied_at IS NULL;

ALTER TABLE sessions ADD COLUMN delivered_offset INTEGER NOT NULL DEFAULT 0;
ALTER TABLE sessions ADD COLUMN dream_ready_offset INTEGER NOT NULL DEFAULT 0;
UPDATE sessions SET delivered_offset=COALESCE((
    SELECT worker_offset FROM worker_projection_cursors c
    WHERE c.session_id=sessions.session_key AND c.history_generation=sessions.history_generation
      AND c.execution_node_id=sessions.execution_node_id),0),
    dream_ready_offset=COALESCE((
    SELECT MAX(worker_offset) FROM worker_event_projection p
    WHERE p.session_id=sessions.session_key AND p.history_generation=sessions.history_generation
      AND p.settlement_kind='finished' AND json_extract(p.execution_purpose,'$')='turn'
      AND (sessions.history_generation>0 OR p.worker_offset>sessions.fork_copied_through)),0);
