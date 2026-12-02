ALTER TABLE sessions ADD COLUMN fork_copied_through INTEGER NOT NULL DEFAULT 0
    CHECK (fork_copied_through >= 0);
