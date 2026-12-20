-- The retired replica pipeline has no runtime readers or writers.
-- Retain host identity, account consent and bindings independently of replica content.
-- Do not discard unsent changes or interrupted imports and captures.
CREATE TEMP TABLE sync_retirement_check (ready INTEGER NOT NULL);
CREATE TEMP TRIGGER require_sync_retirement_ready BEFORE INSERT ON sync_retirement_check
WHEN NEW.ready = 0 BEGIN
    SELECT RAISE(ABORT, 'Finish pending synchronization before retiring replica details');
END;
INSERT INTO sync_retirement_check SELECT NOT EXISTS (
    SELECT 1 FROM sync_outbox
    UNION ALL SELECT 1 FROM sync_import_stages WHERE published = 0
    UNION ALL SELECT 1 FROM sync_capture_batches WHERE state = 'staged'
    UNION ALL SELECT 1 FROM sync_snapshots WHERE state = 'staged'
);
DROP TABLE sync_retirement_check;

DROP VIEW visible_sync_outbox;
DROP TABLE sync_outbox;
DROP TABLE sync_documents;
DROP TABLE sync_resource_capture;
DROP TABLE sync_import_stages;
DROP TABLE sync_snapshot_chunks;
DROP TABLE sync_snapshots;
DROP TABLE sync_capture_batches;
DROP TABLE resource_revisions;
