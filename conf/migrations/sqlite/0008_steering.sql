CREATE TABLE steering_withdrawals (
    session_id TEXT NOT NULL REFERENCES sessions(session_key) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    client_request_id TEXT NOT NULL,
    response_json TEXT NOT NULL,
    PRIMARY KEY (session_id, generation, client_request_id)
);

CREATE INDEX steering_by_turn ON execution_events(session_id, generation, turn_id, event_kind, message_id)
    WHERE event_kind IN ('steeringSubmitted', 'messageCompleted');

PRAGMA user_version = 8;
