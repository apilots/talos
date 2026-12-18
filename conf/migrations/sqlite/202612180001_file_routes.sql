-- Only newly discovered remote owners need a route. Existing rows in files keep
-- their original local or peer location and remain authoritative.
CREATE TABLE file_routes (
    file_id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL,
    node_id TEXT NOT NULL CHECK(length(node_id) > 0)
);
