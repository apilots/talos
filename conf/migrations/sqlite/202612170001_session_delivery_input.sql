-- Preserve internal Session delivery identity on admitted Turn starts without exposing public attribution.
ALTER TABLE agent_events ADD COLUMN delivery_input TEXT
    CHECK (delivery_input IS NULL OR (sequence = 1 AND length(trim(delivery_input)) > 0 AND automation_origin_json IS NULL));
