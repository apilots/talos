-- Earlier versions removed all receipts on Clear, so survivors belong to the current generation.
ALTER TABLE agent_command_idempotency ADD COLUMN history_generation INTEGER NOT NULL DEFAULT 0;
UPDATE agent_command_idempotency AS c
SET history_generation = s.history_generation
FROM sessions AS s WHERE s.session_key = c.session_id;
