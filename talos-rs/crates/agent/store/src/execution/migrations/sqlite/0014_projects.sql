-- A retired ID fences late imports while releasing its directory.
CREATE TABLE projects (
    project_id TEXT PRIMARY KEY,
    user_id TEXT NOT NULL,
    name TEXT,
    directory TEXT,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL,
    UNIQUE (user_id, directory),
    CHECK ((name IS NULL) = (directory IS NULL))
);
