-- Delivery lives with the journal. Accounting is committed at append time.
ALTER TABLE sessions ADD COLUMN delivered_offset INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agent_events ADD COLUMN settled INTEGER NOT NULL DEFAULT 0;
CREATE INDEX outstanding_effects ON agent_events(session_id,generation,event_offset)
    WHERE settlement_json IS NOT NULL AND settled=0;
CREATE TRIGGER reset_delivery AFTER UPDATE OF generation ON sessions
WHEN NEW.generation <> OLD.generation BEGIN
    UPDATE sessions SET delivered_offset=0 WHERE session_id=NEW.session_id;
END;
