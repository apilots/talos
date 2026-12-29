-- Legacy presets have no material and render with the flat finish.
ALTER TABLE agents ADD COLUMN material TEXT
    CHECK (material IS NULL OR (shape IS NOT NULL AND file_id IS NULL));

PRAGMA user_version = 9;
