-- Index the current provider binding, including bindings saved before this upgrade.
-- Invalid or unrelated provider metadata never matches a native session ID.
ALTER TABLE native_session_bindings ADD COLUMN native_session_id TEXT
    GENERATED ALWAYS AS (CASE WHEN json_valid(binding_json)
        THEN json_extract(binding_json, '$.session_id') END) VIRTUAL;
CREATE INDEX native_session_reverse ON native_session_bindings(native_session_id, provider_id);

-- Origin IDs are historical facts. Removing a Session or Project retains the owner's files.
CREATE TABLE artifacts (
    artifact_id TEXT PRIMARY KEY NOT NULL,
    owner_user_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    project_id TEXT,
    agent_id TEXT,
    title TEXT,
    delivery_group TEXT
);
CREATE INDEX artifacts_owner_project ON artifacts(owner_user_id, project_id);

CREATE TABLE artifact_revisions (
    publication INTEGER PRIMARY KEY AUTOINCREMENT,
    artifact_id TEXT NOT NULL REFERENCES artifacts(artifact_id),
    revision INTEGER NOT NULL CHECK(revision > 0),
    owner_user_id TEXT NOT NULL,
    file_id TEXT NOT NULL UNIQUE,
    created_at INTEGER NOT NULL,
    deleted_at INTEGER,
    UNIQUE(artifact_id, revision)
);
CREATE INDEX artifact_library ON artifact_revisions(owner_user_id, publication DESC);

CREATE TABLE artifact_outputs (
    owner_user_id TEXT NOT NULL,
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    publication INTEGER NOT NULL REFERENCES artifact_revisions(publication),
    PRIMARY KEY(owner_user_id, session_id, generation, publication)
);

-- A private attempt may disappear during recovery. Keep its original destination pinned.
CREATE TABLE artifact_publications (
    caller TEXT NOT NULL,
    request_id TEXT NOT NULL,
    request_json TEXT NOT NULL,
    destination_json TEXT NOT NULL,
    attempt_file_id TEXT UNIQUE REFERENCES files(file_id) ON DELETE SET NULL,
    digest BLOB,
    artifact_id TEXT UNIQUE REFERENCES artifacts(artifact_id),
    PRIMARY KEY(caller, request_id)
);

CREATE TRIGGER artifact_file_deleted AFTER UPDATE OF status ON files
WHEN NEW.status = 'deleting'
BEGIN
    UPDATE artifact_revisions SET deleted_at = NEW.updated_at
    WHERE file_id = NEW.file_id AND owner_user_id = NEW.owner_user_id;
END;

CREATE TRIGGER artifact_session_removed AFTER DELETE ON sessions
BEGIN
    DELETE FROM artifact_outputs WHERE session_id = OLD.session_key;
END;

CREATE TRIGGER artifact_session_retired AFTER UPDATE OF settings, retired, generation ON sessions
WHEN NEW.settings IS NULL OR NEW.retired = 1 OR NEW.generation != OLD.generation
BEGIN
    DELETE FROM artifact_outputs WHERE session_id = OLD.session_key AND generation = OLD.generation;
END;

PRAGMA user_version = 2;
