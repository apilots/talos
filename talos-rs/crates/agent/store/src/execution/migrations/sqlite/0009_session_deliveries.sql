CREATE TABLE delivery_chains (
    chain_root_delivery_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    turn_root_key TEXT UNIQUE,
    hop_count INTEGER NOT NULL DEFAULT 0 CHECK (hop_count >= 0)
);

CREATE TABLE session_deliveries (
    fifo_seq INTEGER PRIMARY KEY AUTOINCREMENT,
    delivery_id TEXT NOT NULL UNIQUE,
    request_key TEXT NOT NULL UNIQUE,
    request_fingerprint TEXT NOT NULL,
    requester_kind TEXT NOT NULL CHECK (requester_kind IN ('client', 'tool')),
    user_id TEXT NOT NULL,
    client_request_id TEXT,
    caller_session_id TEXT REFERENCES sessions(session_id),
    caller_turn_id TEXT,
    caller_agent_id TEXT,
    caller_call_id TEXT,
    caller_generation INTEGER CHECK (caller_generation >= 0),
    target_session_id TEXT NOT NULL REFERENCES sessions(session_id),
    target_generation INTEGER NOT NULL CHECK (target_generation >= 0),
    authorized_after_event_seq INTEGER NOT NULL CHECK (authorized_after_event_seq >= 0),
    chain_root_delivery_id TEXT NOT NULL REFERENCES delivery_chains(chain_root_delivery_id),
    parent_delivery_id TEXT REFERENCES session_deliveries(delivery_id),
    input_kind TEXT NOT NULL CHECK (input_kind IN ('text', 'forward')),
    message_id TEXT NOT NULL,
    author_json TEXT NOT NULL,
    message_text TEXT NOT NULL,
    forward_source_session_id TEXT REFERENCES sessions(session_id),
    forward_source_turn_id TEXT,
    forward_source_generation INTEGER CHECK (forward_source_generation >= 0),
    status TEXT NOT NULL CHECK (status IN ('pending', 'admitted', 'rejected')),
    admitted_turn_id TEXT,
    rejected_reason TEXT,
    created_at INTEGER NOT NULL,
    CHECK (
        (requester_kind = 'client'
            AND client_request_id IS NOT NULL
            AND caller_session_id IS NULL
            AND caller_turn_id IS NULL
            AND caller_agent_id IS NULL
            AND caller_call_id IS NULL
            AND caller_generation IS NULL)
        OR
        (requester_kind = 'tool'
            AND client_request_id IS NULL
            AND caller_session_id IS NOT NULL
            AND caller_turn_id IS NOT NULL
            AND caller_agent_id IS NOT NULL
            AND caller_call_id IS NOT NULL
            AND caller_generation IS NOT NULL)
    ),
    CHECK (
        (input_kind = 'text'
            AND forward_source_session_id IS NULL
            AND forward_source_turn_id IS NULL
            AND forward_source_generation IS NULL)
        OR
        (input_kind = 'forward'
            AND forward_source_session_id IS NOT NULL
            AND forward_source_turn_id IS NOT NULL
            AND forward_source_generation IS NOT NULL)
    ),
    CHECK (
        (status = 'pending' AND admitted_turn_id IS NULL AND rejected_reason IS NULL)
        OR
        (status = 'admitted' AND admitted_turn_id IS NOT NULL AND rejected_reason IS NULL)
        OR
        (status = 'rejected' AND admitted_turn_id IS NULL AND rejected_reason IS NOT NULL)
    )
);

CREATE INDEX session_deliveries_target_fifo
    ON session_deliveries(target_session_id, status, fifo_seq);

CREATE INDEX session_deliveries_chain_root
    ON session_deliveries(chain_root_delivery_id, fifo_seq);

CREATE UNIQUE INDEX session_deliveries_admitted_turn
    ON session_deliveries(target_session_id, target_generation, admitted_turn_id)
    WHERE status = 'admitted';
