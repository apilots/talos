CREATE TABLE swarm_tasks (
    task_id TEXT PRIMARY KEY NOT NULL,
    account_id TEXT NOT NULL,
    computer_id TEXT NOT NULL,
    source_id TEXT NOT NULL REFERENCES sessions(session_key) ON DELETE CASCADE,
    source_generation INTEGER NOT NULL,
    objective TEXT NOT NULL,
    objective_revision INTEGER NOT NULL,
    plan_revision INTEGER NOT NULL
);

CREATE INDEX swarm_source ON swarm_tasks(source_id);

CREATE TABLE swarm_assignments (
    task_id TEXT NOT NULL REFERENCES swarm_tasks(task_id) ON DELETE CASCADE,
    member_id TEXT NOT NULL,
    assignment_id TEXT NOT NULL,
    session_id TEXT UNIQUE REFERENCES sessions(session_key) ON DELETE SET NULL,
    generation INTEGER NOT NULL,
    objective_revision INTEGER NOT NULL,
    plan_revision INTEGER NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK (revoked IN (0, 1)),
    PRIMARY KEY (task_id, assignment_id)
);

CREATE UNIQUE INDEX swarm_active_member ON swarm_assignments(task_id, member_id)
    WHERE revoked = 0 AND session_id IS NOT NULL;

-- The immutable post is also the receipt. Its revision and exact body identify
-- the payload, and its sequence is the high-water mark returned at commit.
CREATE TABLE swarm_board_posts (
    task_id TEXT NOT NULL REFERENCES swarm_tasks(task_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL CHECK (seq > 0),
    objective_revision INTEGER NOT NULL,
    plan_revision INTEGER NOT NULL,
    sender TEXT NOT NULL,
    assignment_id TEXT NOT NULL,
    client_request_id TEXT NOT NULL,
    body TEXT NOT NULL,
    PRIMARY KEY (task_id, seq),
    UNIQUE (task_id, sender, assignment_id, client_request_id)
);

PRAGMA user_version = 3;
