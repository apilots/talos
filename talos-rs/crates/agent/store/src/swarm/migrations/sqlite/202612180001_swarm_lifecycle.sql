ALTER TABLE swarms ADD COLUMN coordinator_token_baseline INTEGER NOT NULL DEFAULT 0
    CHECK (coordinator_token_baseline >= 0);
ALTER TABLE swarms ADD COLUMN cancel_reason TEXT;
