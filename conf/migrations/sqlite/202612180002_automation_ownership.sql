-- One-way migration receipt and the managed wake hint only. Definitions and
-- occurrence state are changed exclusively in the owning Worker.
CREATE TABLE worker_automation_routes (
    session_id TEXT PRIMARY KEY REFERENCES sessions(session_key) ON DELETE CASCADE,
    imported INTEGER NOT NULL DEFAULT 0,
    due_at INTEGER
);
CREATE INDEX worker_automation_wake ON worker_automation_routes(due_at) WHERE due_at IS NOT NULL;
