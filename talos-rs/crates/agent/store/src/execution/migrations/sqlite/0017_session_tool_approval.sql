CREATE TABLE session_tool_approvals (
    request_key TEXT PRIMARY KEY,
    token TEXT NOT NULL UNIQUE,
    binding_json TEXT NOT NULL,
    consumed_delivery_id TEXT
);
