CREATE TABLE delivery_chains (
    chain_root_delivery_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    turn_root_key TEXT UNIQUE,
    visited_json TEXT NOT NULL DEFAULT '[]',
    hop_count INTEGER NOT NULL DEFAULT 0 CHECK (hop_count >= 0)
);

ALTER TABLE turn_admissions ADD COLUMN delivery_id TEXT;
ALTER TABLE turn_admissions ADD COLUMN delivery_key TEXT;
ALTER TABLE turn_admissions ADD COLUMN delivery_fingerprint TEXT;
ALTER TABLE turn_admissions ADD COLUMN delivery_chain_root TEXT;
ALTER TABLE turn_admissions ADD COLUMN delivery_metadata TEXT;
CREATE UNIQUE INDEX native_delivery_id ON turn_admissions(delivery_id) WHERE delivery_id IS NOT NULL;
CREATE UNIQUE INDEX native_delivery_key ON turn_admissions(delivery_key) WHERE delivery_key IS NOT NULL;
CREATE INDEX native_delivery_root ON turn_admissions(delivery_chain_root) WHERE delivery_chain_root IS NOT NULL;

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
    parent_delivery_id TEXT,
    input_kind TEXT NOT NULL CHECK (input_kind IN ('text', 'forward')),
    message_id TEXT NOT NULL,
    author_json TEXT NOT NULL,
    message_text TEXT NOT NULL,
    forward_source_session_id TEXT REFERENCES sessions(session_id),
    forward_source_turn_id TEXT,
    forward_source_generation INTEGER CHECK (forward_source_generation >= 0),
    prepared_command_key TEXT,
    prepared_request_id TEXT,
    prepared_turn_id TEXT,
    prepared_input_id TEXT,
    prepared_context_json TEXT,
    prepared_at INTEGER,
    submission_state TEXT NOT NULL CHECK (submission_state IN ('reserved', 'prepared', 'submitting_uncertain')),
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
    )
);

CREATE INDEX session_deliveries_target_fifo
    ON session_deliveries(target_session_id, fifo_seq);

CREATE INDEX session_deliveries_chain_root
    ON session_deliveries(chain_root_delivery_id, fifo_seq);

CREATE UNIQUE INDEX session_deliveries_prepared_turn
    ON session_deliveries(target_session_id, target_generation, prepared_turn_id)
    WHERE prepared_turn_id IS NOT NULL;

CREATE UNIQUE INDEX session_deliveries_prepared_command
    ON session_deliveries(target_session_id, target_generation, prepared_command_key)
    WHERE prepared_command_key IS NOT NULL;

CREATE VIEW delivery_metadata_source AS SELECT fifo_seq, delivery_id, request_key, request_fingerprint, chain_root_delivery_id,
       json_object('fifo_seq', fifo_seq,
       'requester_kind', requester_kind,
       'user_id', user_id,
       'caller_session_id', caller_session_id,
       'caller_agent_id', caller_agent_id,
       'caller_generation', caller_generation,
       'authorized_after_event_seq', authorized_after_event_seq,
       'parent_delivery_id', parent_delivery_id,
       'message_id', message_id,
       'author_json', author_json,
       'forward_source_session_id', forward_source_session_id,
       'forward_source_turn_id', forward_source_turn_id,
       'forward_source_generation', forward_source_generation) AS metadata
FROM session_deliveries;

CREATE VIEW live_deliveries AS
SELECT delivery_id, request_key, request_fingerprint, chain_root_delivery_id,
       target_session_id, target_generation, fifo_seq, requester_kind,
       user_id, caller_session_id, caller_agent_id, caller_generation,
       authorized_after_event_seq, parent_delivery_id, message_id, author_json,
       forward_source_session_id, forward_source_turn_id, forward_source_generation, 'pending' AS status, NULL AS admitted_turn_id
FROM session_deliveries
UNION ALL
SELECT delivery_id, delivery_key, delivery_fingerprint, delivery_chain_root, session_id, generation,
       json_extract(delivery_metadata, '$.fifo_seq'),
       json_extract(delivery_metadata, '$.requester_kind'),
       json_extract(delivery_metadata, '$.user_id'),
       json_extract(delivery_metadata, '$.caller_session_id'),
       json_extract(delivery_metadata, '$.caller_agent_id'),
       json_extract(delivery_metadata, '$.caller_generation'),
       json_extract(delivery_metadata, '$.authorized_after_event_seq'),
       json_extract(delivery_metadata, '$.parent_delivery_id'),
       json_extract(delivery_metadata, '$.message_id'),
       json_extract(delivery_metadata, '$.author_json'),
       json_extract(delivery_metadata, '$.forward_source_session_id'),
       json_extract(delivery_metadata, '$.forward_source_turn_id'),
       json_extract(delivery_metadata, '$.forward_source_generation'),
       'admitted', turn_id
FROM turn_admissions WHERE delivery_id IS NOT NULL;

-- A client chain can disappear once its last native input and descendant are gone.
CREATE TRIGGER release_cleared_chain AFTER DELETE ON turn_admissions
WHEN OLD.delivery_chain_root IS NOT NULL
BEGIN
    DELETE FROM delivery_chains
    WHERE chain_root_delivery_id = OLD.delivery_chain_root AND turn_root_key IS NULL
      AND NOT EXISTS (SELECT 1 FROM live_deliveries WHERE chain_root_delivery_id = OLD.delivery_chain_root);
END;

CREATE TABLE session_tool_approvals (
    request_key TEXT PRIMARY KEY,
    token TEXT NOT NULL UNIQUE,
    binding_json TEXT NOT NULL,
    consumed_delivery_id TEXT
);

CREATE TABLE session_delivery_policy (
    session_id TEXT PRIMARY KEY,
    generation INTEGER,
    binding_json TEXT,
    context_json TEXT,
    origin TEXT NOT NULL DEFAULT 'product' CHECK (origin IN ('product', 'localFallback'))
);
