CREATE TABLE IF NOT EXISTS pending_handoffs(
 receipt TEXT NOT NULL UNIQUE DEFAULT (lower(hex(randomblob(16)))),
 owner TEXT NOT NULL,node TEXT NOT NULL,kind TEXT NOT NULL,resource TEXT NOT NULL,payload TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS pending_by_binding ON pending_handoffs(owner,node);
