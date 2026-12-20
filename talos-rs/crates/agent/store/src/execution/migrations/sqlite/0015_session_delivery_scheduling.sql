CREATE TABLE session_queue_epoch_seq (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    last_epoch INTEGER NOT NULL DEFAULT 0 CHECK (last_epoch >= 0)
);

CREATE TABLE session_queue_owners (
    owner_id TEXT PRIMARY KEY,
    owner_epoch INTEGER NOT NULL CHECK (owner_epoch >= 1),
    unresolved INTEGER NOT NULL DEFAULT 0 CHECK (unresolved IN (0, 1)),
    last_revision INTEGER NOT NULL DEFAULT 0 CHECK (last_revision >= 0),
    updated_at INTEGER NOT NULL
);

CREATE TABLE session_queue_priority (
    session_id TEXT NOT NULL REFERENCES sessions(session_id) ON DELETE CASCADE,
    owner_id TEXT NOT NULL REFERENCES session_queue_owners(owner_id) ON DELETE CASCADE,
    owner_epoch INTEGER NOT NULL CHECK (owner_epoch >= 1),
    owner_revision INTEGER NOT NULL DEFAULT 0 CHECK (owner_revision >= 0),
    generation INTEGER NOT NULL CHECK (generation >= 0),
    pending_user_count INTEGER NOT NULL DEFAULT 0 CHECK (pending_user_count >= 0),
    queue_held INTEGER NOT NULL DEFAULT 0 CHECK (queue_held IN (0, 1)),
    unresolved INTEGER NOT NULL DEFAULT 0 CHECK (unresolved IN (0, 1)),
    updated_at INTEGER NOT NULL,
    PRIMARY KEY (session_id, owner_id)
);

CREATE INDEX session_queue_priority_owner_idx
    ON session_queue_priority(owner_id, owner_epoch);
