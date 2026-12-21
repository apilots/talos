-- Empty Sessions can be pinned before their first execution.
CREATE TABLE session_display (
    session_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    agent_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    title TEXT,
    pinned INTEGER NOT NULL
);
