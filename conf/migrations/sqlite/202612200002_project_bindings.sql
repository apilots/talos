-- Keep unmigrated rows only until the owning Computer acknowledges import.
CREATE TABLE legacy_project_details (
    project_id TEXT PRIMARY KEY REFERENCES projects(project_id) ON DELETE CASCADE,
    name TEXT NOT NULL,
    directory TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    updated_at INTEGER NOT NULL
);
INSERT INTO legacy_project_details SELECT project_id,name,directory,created_at,updated_at FROM projects;
DROP INDEX projects_owner_node_directory;
ALTER TABLE projects DROP COLUMN directory;
ALTER TABLE projects DROP COLUMN name;
ALTER TABLE projects DROP COLUMN created_at;
ALTER TABLE projects DROP COLUMN updated_at;
ALTER TABLE projects ADD COLUMN state TEXT NOT NULL DEFAULT 'active'
    CHECK (state IN ('pending','active','retiring'));
CREATE INDEX projects_owner_node ON projects(user_id,execution_node_id);
