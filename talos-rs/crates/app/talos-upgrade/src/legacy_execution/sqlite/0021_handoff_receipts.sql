CREATE TABLE handoff_receipts (
    receipt TEXT PRIMARY KEY,
    digest BLOB NOT NULL,
    owner TEXT NOT NULL,
    kind TEXT NOT NULL,
    resource_id TEXT NOT NULL
);
