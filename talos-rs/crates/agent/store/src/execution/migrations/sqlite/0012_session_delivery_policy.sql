-- Product-owned configuration is published before autonomous delivery admission.
-- Keep invalidation across clear and failed product writes; never fall back to old Turns.
CREATE TABLE session_delivery_policy (
    session_id TEXT PRIMARY KEY,
    generation INTEGER,
    binding_json TEXT,
    context_json TEXT
);
