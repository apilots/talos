-- Only the owning Worker accepts legacy tree imports. Persist its acknowledgement
-- so a restart cannot resend the subsequently projected child directory.
ALTER TABLE sessions ADD COLUMN child_tree_imported INTEGER NOT NULL DEFAULT 0;
