CREATE TABLE swarm_tasks (
    task_id TEXT PRIMARY KEY NOT NULL,
    account_id TEXT NOT NULL,
    computer_id TEXT NOT NULL,
    source_id TEXT NOT NULL REFERENCES sessions(session_key) ON DELETE CASCADE,
    source_generation INTEGER NOT NULL,
    objective TEXT NOT NULL,
    objective_revision INTEGER NOT NULL,
    plan_revision INTEGER NOT NULL,
    status TEXT NOT NULL DEFAULT 'planning'
        CHECK (status IN ('planning', 'pendingConfirmation', 'active', 'cancelling', 'cancelled', 'completed', 'failed')),
    plan_json TEXT,
    -- Only owner starts opt in to automatic, single-Turn dispatch.
    start_request_id TEXT,
    UNIQUE(source_id, source_generation, account_id, computer_id, start_request_id)
);

CREATE INDEX swarm_source ON swarm_tasks(source_id);

CREATE TABLE swarm_assignments (
    task_id TEXT NOT NULL REFERENCES swarm_tasks(task_id) ON DELETE CASCADE,
    member_id TEXT NOT NULL,
    assignment_id TEXT NOT NULL,
    session_id TEXT UNIQUE REFERENCES sessions(session_key) ON DELETE SET NULL,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','running','completed','failed')),
    provisioned INTEGER NOT NULL DEFAULT 0 CHECK (provisioned IN (0, 1)),
    generation INTEGER NOT NULL,
    objective_revision INTEGER NOT NULL,
    plan_revision INTEGER NOT NULL,
    revoked INTEGER NOT NULL DEFAULT 0 CHECK (revoked IN (0, 1)),
    PRIMARY KEY (task_id, assignment_id)
);

CREATE UNIQUE INDEX swarm_active_member ON swarm_assignments(task_id, member_id)
    WHERE revoked = 0;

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

-- The marker survives source deletion and revocation. A retained member
-- transcript must never become an ordinary Session.
CREATE TABLE swarm_private_roots (
    session_id TEXT PRIMARY KEY NOT NULL REFERENCES sessions(session_key) ON DELETE CASCADE,
    task_id TEXT NOT NULL,
    assignment_id TEXT NOT NULL,
    UNIQUE(task_id, assignment_id)
);

CREATE VIEW swarm_private_sessions AS
    SELECT session_id, task_id, assignment_id FROM swarm_private_roots
    UNION ALL SELECT s.session_key, r.task_id, r.assignment_id FROM sessions s
        JOIN swarm_private_roots r ON r.session_id = s.tree_root_session_id
    UNION ALL SELECT c.session_id, r.task_id, r.assignment_id FROM child_sessions c
        JOIN swarm_private_roots r ON r.session_id = c.root_id;

CREATE TABLE swarm_commands (
    task_id TEXT NOT NULL REFERENCES swarm_tasks(task_id) ON DELETE CASCADE,
    caller TEXT NOT NULL,
    operation TEXT NOT NULL,
    request_id TEXT NOT NULL,
    request_hash BLOB NOT NULL,
    receipt TEXT NOT NULL,
    PRIMARY KEY (task_id, caller, operation, request_id)
);

PRAGMA user_version = 3;
