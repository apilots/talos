-- NULL identifies an existing delegated child. A Side is bound to one root history.
ALTER TABLE child_sessions ADD COLUMN side_generation INTEGER;
ALTER TABLE child_sessions ADD COLUMN side_title TEXT;

PRAGMA user_version = 10;
