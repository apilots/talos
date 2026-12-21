-- A failed usage write cannot roll back an already finished Turn.
ALTER TABLE agent_events ADD COLUMN usage_pending INTEGER NOT NULL DEFAULT 0;
