-- Swarm team coordination tables (zero changes to sessions).

CREATE TABLE swarms (
    swarm_id TEXT PRIMARY KEY CHECK (length(trim(swarm_id)) > 0),
    user_id TEXT NOT NULL CHECK (length(trim(user_id)) > 0),
    coordinator_session_id TEXT NOT NULL CHECK (length(trim(coordinator_session_id)) > 0),
    client_request_id TEXT NOT NULL CHECK (length(trim(client_request_id)) > 0),
    title TEXT NOT NULL,
    objective TEXT NOT NULL,
    plan_preview_json TEXT CHECK (plan_preview_json IS NULL OR json_valid(plan_preview_json)),
    plan_confirmed INTEGER NOT NULL DEFAULT 0 CHECK (plan_confirmed IN (0, 1)),
    status TEXT NOT NULL CHECK (
        status IN ('pending_confirmation', 'active', 'completed', 'cancelled', 'failed')
    ),
    max_concurrency INTEGER NOT NULL DEFAULT 4 CHECK (max_concurrency >= 1),
    budget_json TEXT CHECK (budget_json IS NULL OR json_valid(budget_json)),
    latest_seq INTEGER NOT NULL DEFAULT 0 CHECK (latest_seq >= 0),
    coordinator_last_read_seq INTEGER NOT NULL DEFAULT 0 CHECK (coordinator_last_read_seq >= 0),
    coordinator_wakeup_pending INTEGER NOT NULL DEFAULT 0 CHECK (coordinator_wakeup_pending IN (0, 1)),
    last_board_at INTEGER,
    stall_notified_seq INTEGER CHECK (stall_notified_seq IS NULL OR stall_notified_seq >= 0),
    created_at INTEGER NOT NULL,
    closed_at INTEGER,
    CHECK (status != 'active' OR plan_confirmed = 1),
    UNIQUE (coordinator_session_id, client_request_id)
);

CREATE INDEX idx_swarms_status
    ON swarms (status, created_at);

CREATE INDEX idx_swarms_coordinator_session
    ON swarms (coordinator_session_id, created_at DESC);

CREATE INDEX idx_swarms_user
    ON swarms (user_id, created_at DESC);

CREATE TABLE swarm_members (
    swarm_id TEXT NOT NULL REFERENCES swarms(swarm_id) ON DELETE CASCADE,
    member_name TEXT NOT NULL CHECK (length(trim(member_name)) > 0),
    session_id TEXT NOT NULL UNIQUE CHECK (length(trim(session_id)) > 0),
    agent_path TEXT NOT NULL CHECK (length(trim(agent_path)) > 0),
    role TEXT NOT NULL CHECK (role IN ('worker', 'verifier', 'integrator')),
    workspace_mode TEXT NOT NULL CHECK (workspace_mode IN ('inherit', 'worktree')),
    worktree_checkout_root TEXT,
    worktree_base_rev TEXT,
    landed_rev TEXT,
    owned_paths_json TEXT NOT NULL CHECK (json_valid(owned_paths_json)),
    exclusions_json TEXT NOT NULL CHECK (json_valid(exclusions_json)),
    activity_state TEXT NOT NULL CHECK (
        activity_state IN (
            'working',
            'waiting',
            'paused_approval',
            'paused_quota',
            'paused_auth',
            'removed'
        )
    ),
    pause_reason TEXT,
    pending_turn_id TEXT,
    pending_action_id TEXT,
    last_read_seq INTEGER NOT NULL DEFAULT 0 CHECK (last_read_seq >= 0),
    last_post_seq INTEGER NOT NULL DEFAULT 0 CHECK (last_post_seq >= 0),
    created_at INTEGER NOT NULL,
    removed_at INTEGER,
    PRIMARY KEY (swarm_id, member_name)
);

CREATE INDEX idx_swarm_members_state
    ON swarm_members (swarm_id, activity_state);

CREATE TABLE swarm_board_posts (
    swarm_id TEXT NOT NULL REFERENCES swarms(swarm_id) ON DELETE CASCADE,
    seq INTEGER NOT NULL CHECK (seq >= 1),
    sender TEXT NOT NULL CHECK (length(trim(sender)) > 0),
    recipients_json TEXT NOT NULL CHECK (json_valid(recipients_json)),
    kind TEXT NOT NULL CHECK (
        kind IN (
            'brief',
            'update',
            'question',
            'handoff',
            'review',
            'landing',
            'monitor',
            'summary',
            'cancel'
        )
    ),
    outcome TEXT CHECK (
        outcome IS NULL
        OR outcome IN ('done', 'approved', 'changes_requested', 'blocked', 'stalled', 'failed')
    ),
    reply_to_seq INTEGER CHECK (reply_to_seq IS NULL OR reply_to_seq >= 1),
    body TEXT NOT NULL,
    evidence_json TEXT CHECK (evidence_json IS NULL OR json_valid(evidence_json)),
    created_at INTEGER NOT NULL,
    PRIMARY KEY (swarm_id, seq)
);

CREATE INDEX idx_swarm_board_posts_sender
    ON swarm_board_posts (swarm_id, sender, seq);

CREATE INDEX idx_swarm_board_posts_kind
    ON swarm_board_posts (swarm_id, kind, seq);
