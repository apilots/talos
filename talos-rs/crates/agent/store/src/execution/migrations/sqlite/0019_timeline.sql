-- One ordered stream for journal positions and notices. Public IDs never use journal offsets.
CREATE TABLE timeline (
    event_seq INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    worker_offset INTEGER UNIQUE REFERENCES agent_events(event_offset) ON DELETE CASCADE,
    legacy_seq INTEGER,
    notice_json TEXT,
    notice_key TEXT,
    persisted_at INTEGER NOT NULL DEFAULT (unixepoch()),
    CHECK ((worker_offset IS NULL) <> (notice_json IS NULL)),
    UNIQUE(session_id, generation, legacy_seq),
    UNIQUE(session_id, generation, turn_id, notice_key)
);
-- Reserve the lower range for imported public cursors.
INSERT INTO sqlite_sequence(name,seq) VALUES('timeline',1125899906842624 + (random() & 1125899906842623));
CREATE INDEX timeline_order ON timeline(session_id,generation,coalesce(legacy_seq,event_seq));
CREATE INDEX timeline_turn ON timeline(session_id,generation,turn_id,worker_offset);
INSERT INTO timeline(session_id,generation,turn_id,worker_offset)
SELECT session_id,generation,turn_id,event_offset FROM agent_events ORDER BY event_offset;
CREATE TRIGGER append_timeline AFTER INSERT ON agent_events BEGIN
    INSERT INTO timeline(session_id,generation,turn_id,worker_offset)
    VALUES(NEW.session_id,NEW.generation,NEW.turn_id,NEW.event_offset);
END;
