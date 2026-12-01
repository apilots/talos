CREATE TABLE session_activity (
    event_offset INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL REFERENCES sessions(session_id),
    generation INTEGER NOT NULL,
    occurred_at INTEGER NOT NULL,
    activity_json TEXT NOT NULL
);
CREATE INDEX session_activity_replay ON session_activity(session_id, generation, event_offset);
