-- A scheduled primary Session may not have an execution row until its first Turn.
CREATE TABLE automation_sessions (
    session_id TEXT PRIMARY KEY,
    owner TEXT NOT NULL,
    context_json TEXT NOT NULL,
    remote INTEGER NOT NULL,
    coordinator_id TEXT NOT NULL,
    imported INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX automation_owner ON automation_sessions(owner,session_id);

-- Keep the original typed definition as the CAS value. Indexed fields are
-- derived from it so control updates cannot diverge from scheduling decisions.
CREATE TABLE automation_definitions (
    id TEXT PRIMARY KEY,
    session_id TEXT NOT NULL REFERENCES automation_sessions(session_id) ON DELETE CASCADE,
    kind TEXT NOT NULL CHECK(kind IN ('goal','loop')),
    body TEXT NOT NULL CHECK(json_extract(body,'$.id')=id AND json_extract(body,'$.sessionId')=session_id),
    status TEXT GENERATED ALWAYS AS (json_extract(body,'$.status')) VIRTUAL,
    created_at INTEGER GENERATED ALWAYS AS (json_extract(body,'$.createdAt')) VIRTUAL,
    activation_turn_id TEXT,
    activation_call_id TEXT,
    pending_turn_id TEXT,
    cleared INTEGER NOT NULL DEFAULT 0,
    UNIQUE(session_id,activation_turn_id,activation_call_id)
);
CREATE UNIQUE INDEX unfinished_goal ON automation_definitions(session_id)
    WHERE kind='goal' AND status IN ('active','paused');
CREATE INDEX definitions_by_session ON automation_definitions(session_id,kind,created_at,id);
CREATE INDEX definitions_by_state ON automation_definitions(kind,status,session_id) WHERE cleared=0;

-- Dynamic Goal activation attaches to an existing admitted Run. Leave its
-- original command unchanged so retry/idempotency comparison stays exact.
ALTER TABLE turn_admissions ADD COLUMN activated_goal_json TEXT;
ALTER TABLE turn_admissions ADD COLUMN loop_decision_json TEXT;
ALTER TABLE turn_admissions ADD COLUMN accounted_tokens INTEGER NOT NULL DEFAULT 0 CHECK(accounted_tokens>=0);

-- Only new, relevant settlement facts enter the scan. A retry reads the same
-- sequence and receipt as the original waiter or terminal event.
ALTER TABLE turn_admissions ADD COLUMN explicit_automation INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agent_events ADD COLUMN automation_pending INTEGER NOT NULL DEFAULT 0;
ALTER TABLE agent_events ADD COLUMN automation_notice TEXT;
CREATE INDEX pending_automation ON agent_events(event_offset) WHERE automation_pending=1;
