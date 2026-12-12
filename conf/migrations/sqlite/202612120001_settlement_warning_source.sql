-- A Turn can settle several times in the same second. Each warning belongs to one receipt.
ALTER TABLE agent_events ADD COLUMN settlement_worker_offset INTEGER
    CHECK (settlement_worker_offset IS NULL OR sequence IS NULL);

CREATE UNIQUE INDEX agent_events_settlement_warning
    ON agent_events(session_id, history_generation, settlement_worker_offset, payload_json)
    WHERE settlement_worker_offset IS NOT NULL;
