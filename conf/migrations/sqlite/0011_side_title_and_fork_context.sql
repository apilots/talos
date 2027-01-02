-- Preserve existing manual titles when migrating Side metadata.
UPDATE sessions
SET title = (SELECT c.side_title FROM child_sessions c WHERE c.session_id = sessions.session_key)
WHERE (title IS NULL OR title = '')
  AND EXISTS (SELECT 1 FROM child_sessions c WHERE c.session_id = sessions.session_key AND c.side_title IS NOT NULL);

ALTER TABLE child_sessions DROP COLUMN side_title;
ALTER TABLE sessions ADD COLUMN fork_context TEXT;

PRAGMA user_version = 11;
