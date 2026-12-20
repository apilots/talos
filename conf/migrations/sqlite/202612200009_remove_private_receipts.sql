-- Accounting was extracted in 202612200001 and waiting action IDs in 202612200006.
-- Only scrub rows with a committed Worker mapping. Leave unmapped histories untouched.
UPDATE agent_events
SET payload_json = CASE json_extract(payload_json, '$.type')
    WHEN 'turnFailed' THEN '{"type":"turnFailed"}'
    ELSE 'null' END
WHERE sequence IS NOT NULL
  AND event_seq IN (SELECT product_event_seq FROM worker_event_projection)
  AND json_extract(payload_json, '$.type') NOT IN ('turnStarted', 'turnCompleted');
ALTER TABLE worker_event_projection DROP COLUMN settlement_json;
