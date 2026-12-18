-- Verified keys are staged by the exclusive initializer, inside this transaction.
CREATE TEMP TABLE IF NOT EXISTS verified_delivery_keys(fifo_seq INTEGER PRIMARY KEY, digest TEXT NOT NULL);
ALTER TABLE turn_admissions ADD COLUMN delivery_id TEXT;
ALTER TABLE turn_admissions ADD COLUMN delivery_key TEXT;
ALTER TABLE turn_admissions ADD COLUMN delivery_fingerprint TEXT;
ALTER TABLE turn_admissions ADD COLUMN delivery_chain_root TEXT;
ALTER TABLE turn_admissions ADD COLUMN delivery_metadata TEXT;
CREATE UNIQUE INDEX native_delivery_id ON turn_admissions(delivery_id) WHERE delivery_id IS NOT NULL;
CREATE UNIQUE INDEX native_delivery_key ON turn_admissions(delivery_key) WHERE delivery_key IS NOT NULL;
CREATE INDEX native_delivery_root ON turn_admissions(delivery_chain_root) WHERE delivery_chain_root IS NOT NULL;

UPDATE session_deliveries SET request_key = (
    SELECT digest FROM verified_delivery_keys v WHERE v.fifo_seq = session_deliveries.fifo_seq
);
DROP TABLE verified_delivery_keys;

-- Preserve cycle checks for descendants even if an earlier target clears history.
-- Consumed confirmation tokens remain guarded by session_tool_approvals.
UPDATE delivery_chains SET turn_root_key = NULL
WHERE json_array_length(turn_root_key) = 2 AND json_extract(turn_root_key, '$[0]') = 'explicit-approval';
ALTER TABLE delivery_chains ADD COLUMN visited_json TEXT NOT NULL DEFAULT '[]';
UPDATE delivery_chains AS c SET visited_json = (
    SELECT json_group_array(id) FROM (
        SELECT target_session_id AS id FROM session_deliveries WHERE chain_root_delivery_id = c.chain_root_delivery_id AND status = 'admitted'
        UNION SELECT caller_session_id FROM session_deliveries WHERE chain_root_delivery_id = c.chain_root_delivery_id AND status = 'admitted' AND caller_session_id IS NOT NULL
    )
);

UPDATE turn_admissions AS a SET (delivery_id, delivery_key, delivery_fingerprint, delivery_chain_root, delivery_metadata) =
    (SELECT d.delivery_id, d.request_key, d.request_fingerprint, d.chain_root_delivery_id, json_object('fifo_seq', fifo_seq,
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
       'forward_source_generation', forward_source_generation)
     FROM session_deliveries d
     WHERE d.target_session_id = a.session_id AND d.target_generation = a.generation
       AND d.admitted_turn_id = a.turn_id AND d.delivery_id = json_extract(a.request_json, '$.params.delivery_input'))
WHERE json_extract(a.request_json, '$.params.delivery_input') IS NOT NULL AND input_id NOT LIKE 'fork-history:%';


DROP INDEX session_deliveries_target_fifo;
DROP INDEX session_deliveries_chain_root;
DROP INDEX session_deliveries_prepared_turn;
DROP INDEX session_deliveries_prepared_command;
ALTER TABLE session_deliveries RENAME TO legacy_deliveries;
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

INSERT INTO session_deliveries (fifo_seq, delivery_id, request_key, request_fingerprint,
       requester_kind, user_id, client_request_id, caller_session_id,
       caller_turn_id, caller_agent_id, caller_call_id, caller_generation,
       target_session_id, target_generation, authorized_after_event_seq, chain_root_delivery_id,
       parent_delivery_id, input_kind, message_id, author_json,
       message_text, forward_source_session_id, forward_source_turn_id, forward_source_generation,
       prepared_command_key, prepared_request_id, prepared_turn_id, prepared_input_id,
       prepared_context_json, prepared_at, submission_state, created_at)
SELECT fifo_seq, delivery_id, request_key, request_fingerprint,
       requester_kind, user_id, client_request_id, caller_session_id,
       caller_turn_id, caller_agent_id, caller_call_id, caller_generation,
       target_session_id, target_generation, authorized_after_event_seq, chain_root_delivery_id,
       parent_delivery_id, input_kind, message_id, author_json,
       message_text, forward_source_session_id, forward_source_turn_id, forward_source_generation,
       prepared_command_key, prepared_request_id, prepared_turn_id, prepared_input_id,
       prepared_context_json, prepared_at, submission_state, created_at FROM legacy_deliveries WHERE status = 'pending';
UPDATE sqlite_sequence SET seq = (SELECT seq FROM sqlite_sequence WHERE name = 'legacy_deliveries')
WHERE name = 'session_deliveries' AND EXISTS (SELECT 1 FROM sqlite_sequence WHERE name='legacy_deliveries');
UPDATE legacy_deliveries SET parent_delivery_id = NULL;
DROP TABLE legacy_deliveries;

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
DELETE FROM delivery_chains WHERE turn_root_key IS NULL
  AND NOT EXISTS (SELECT 1 FROM live_deliveries WHERE chain_root_delivery_id = delivery_chains.chain_root_delivery_id);
