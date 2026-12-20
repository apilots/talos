-- Dream progress is staged for transfer to the owning Worker before this migration.
DROP TABLE session_dream_cursors;
ALTER TABLE sessions DROP COLUMN dream_ready_offset;
