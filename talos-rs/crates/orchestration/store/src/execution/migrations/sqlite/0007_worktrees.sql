CREATE TABLE worktree_bindings (
    session_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    checkout_root TEXT UNIQUE NOT NULL,
    binding_json TEXT NOT NULL
);
CREATE TABLE worktree_operations (
    session_id TEXT NOT NULL,
    turn_id TEXT NOT NULL,
    operation_id TEXT NOT NULL,
    user_id TEXT NOT NULL,
    request_json TEXT NOT NULL,
    git_operation_id TEXT NOT NULL,
    notice_json TEXT NOT NULL,
    source_json TEXT NOT NULL,
    removal_json TEXT,
    result_json TEXT,
    PRIMARY KEY(session_id, turn_id, operation_id)
);
