ALTER TABLE session_deliveries ADD COLUMN prepared_command_key TEXT;
ALTER TABLE session_deliveries ADD COLUMN prepared_request_id TEXT;
ALTER TABLE session_deliveries ADD COLUMN prepared_turn_id TEXT;
ALTER TABLE session_deliveries ADD COLUMN prepared_input_id TEXT;
ALTER TABLE session_deliveries ADD COLUMN prepared_context_json TEXT;
ALTER TABLE session_deliveries ADD COLUMN prepared_at INTEGER;
ALTER TABLE session_deliveries ADD COLUMN submission_state TEXT NOT NULL DEFAULT 'reserved'
    CHECK (submission_state IN ('reserved', 'prepared', 'submitting_uncertain', 'admitted', 'rejected'));

UPDATE session_deliveries
SET submission_state = status
WHERE status IN ('admitted', 'rejected');

CREATE UNIQUE INDEX session_deliveries_prepared_turn
    ON session_deliveries(target_session_id, target_generation, prepared_turn_id)
    WHERE prepared_turn_id IS NOT NULL;

CREATE UNIQUE INDEX session_deliveries_prepared_command
    ON session_deliveries(target_session_id, target_generation, prepared_command_key)
    WHERE prepared_command_key IS NOT NULL;
