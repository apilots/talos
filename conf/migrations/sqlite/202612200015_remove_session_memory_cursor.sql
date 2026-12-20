-- Preserve old progress until it has been transferred to the Worker.
CREATE TEMP TABLE memory_cursor_check (ready INTEGER);
CREATE TEMP TRIGGER require_empty_memory_cursor BEFORE INSERT ON memory_cursor_check
WHEN NEW.ready = 0 BEGIN
    SELECT RAISE(ABORT, 'Transfer session memory progress to the Worker before upgrading');
END;
INSERT INTO memory_cursor_check SELECT NOT EXISTS (
    SELECT 1 FROM sessions WHERE memory_processed_until_event_seq <> 0
);
DROP TABLE memory_cursor_check;
ALTER TABLE sessions DROP COLUMN memory_processed_until_event_seq;
