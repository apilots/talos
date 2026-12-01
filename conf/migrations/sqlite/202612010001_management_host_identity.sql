CREATE TABLE management_host_identity (
    singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
    host_id TEXT NOT NULL CHECK (host_id <> '')
);

INSERT INTO management_host_identity (singleton, host_id)
SELECT singleton, peer_id FROM sync_identity WHERE peer_id <> '';
