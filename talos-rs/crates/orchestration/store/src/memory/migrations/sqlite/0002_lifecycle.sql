-- Existing entries predate lifecycle metadata and are permanent and active.
ALTER TABLE memory_entries ADD COLUMN durability TEXT NOT NULL DEFAULT 'permanent'
    CHECK (durability IN ('permanent', 'temporary'));
ALTER TABLE memory_entries ADD COLUMN expires_at INTEGER
    CHECK ((durability = 'permanent' AND expires_at IS NULL)
        OR (durability = 'temporary' AND expires_at IS NOT NULL AND expires_at > occurred_at));
ALTER TABLE memory_entries ADD COLUMN archived INTEGER NOT NULL DEFAULT 0 CHECK (archived IN (0, 1));
ALTER TABLE memory_entries ADD COLUMN project_id TEXT;
