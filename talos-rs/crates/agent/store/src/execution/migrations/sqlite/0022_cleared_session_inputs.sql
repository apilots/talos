-- Session sends use an owner-scoped digest as their identity. Keep no message or request body.
CREATE TABLE cleared_session_inputs (input_id TEXT PRIMARY KEY NOT NULL) WITHOUT ROWID;
