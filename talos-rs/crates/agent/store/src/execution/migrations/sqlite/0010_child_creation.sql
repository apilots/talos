ALTER TABLE child_sessions ADD COLUMN created_at INTEGER NOT NULL DEFAULT 0;
UPDATE child_sessions SET created_at = last_activity;
