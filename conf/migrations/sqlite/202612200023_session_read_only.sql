-- Sync replicas retain local read-only visibility; live Sessions all run on Worker.
DROP INDEX sessions_worker_scan;
ALTER TABLE sessions ADD COLUMN read_only INTEGER NOT NULL DEFAULT 0 CHECK (read_only IN (0, 1));
UPDATE sessions SET read_only=1 WHERE execution_architecture <> 'worker';
ALTER TABLE sessions DROP COLUMN execution_architecture;
CREATE INDEX sessions_executable_scan ON sessions(created_at DESC, session_key) WHERE read_only=0;
