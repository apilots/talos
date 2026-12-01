-- Git placement can publish before its Turn is admitted. Index the two durable
-- steps separately from the display payload so a retried operation can reuse them.
ALTER TABLE agent_events ADD COLUMN placement_stage TEXT
    CHECK (placement_stage IS NULL OR (sequence IS NULL AND placement_stage IN ('started', 'finished')));

CREATE UNIQUE INDEX agent_events_git_placement_stage
    ON agent_events(session_id, history_generation, turn_id, placement_stage)
    WHERE placement_stage IS NOT NULL;
