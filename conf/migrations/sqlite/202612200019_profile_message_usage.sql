-- A user Turn contributes one request and one reply only at completion.
-- Empty Turn IDs are reserved for the aggregate transferred from older releases.
CREATE TABLE profile_message_usage (
    session_id TEXT NOT NULL REFERENCES sessions(session_key) ON DELETE CASCADE,
    turn_id TEXT NOT NULL,
    messages INTEGER NOT NULL CHECK (messages >= 0),
    PRIMARY KEY(session_id, turn_id)
);
CREATE TRIGGER profile_messages_clear AFTER UPDATE OF history_generation ON sessions
WHEN OLD.history_generation <> NEW.history_generation BEGIN
    DELETE FROM profile_message_usage WHERE session_id = OLD.session_key;
END;

CREATE TEMP TABLE IF NOT EXISTS legacy_profile_messages(session_id TEXT, messages INTEGER);
INSERT INTO profile_message_usage SELECT session_id, '', messages FROM legacy_profile_messages;
DROP TABLE temp.legacy_profile_messages;
