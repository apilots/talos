CREATE TABLE steering_withdrawals (
    session_id TEXT NOT NULL REFERENCES sessions(session_key) ON DELETE CASCADE,
    generation INTEGER NOT NULL,
    client_request_id TEXT NOT NULL,
    response_json TEXT NOT NULL,
    PRIMARY KEY (session_id, generation, client_request_id)
);

PRAGMA user_version = 8;
