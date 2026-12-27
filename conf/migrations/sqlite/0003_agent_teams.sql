-- Agent Teams grouping and per-Team Leader role (integrated after 0002).

CREATE TABLE agent_teams (
    team_id TEXT PRIMARY KEY NOT NULL CHECK (length(trim(team_id)) > 0),
    user_id TEXT NOT NULL CHECK (length(trim(user_id)) > 0),
    name TEXT NOT NULL CHECK (length(trim(name)) > 0),
    name_key TEXT NOT NULL CHECK (length(trim(name_key)) > 0),
    is_default INTEGER NOT NULL DEFAULT 0 CHECK (is_default IN (0, 1)),
    created_at INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0
);

CREATE INDEX agent_teams_owner
    ON agent_teams(user_id, is_default DESC, created_at ASC, team_id ASC);
CREATE UNIQUE INDEX agent_teams_owner_name
    ON agent_teams(user_id, name_key);
CREATE UNIQUE INDEX agent_teams_owner_default
    ON agent_teams(user_id)
    WHERE is_default = 1;

ALTER TABLE agents ADD COLUMN team_id TEXT REFERENCES agent_teams(team_id);
ALTER TABLE agents ADD COLUMN role TEXT CHECK (role IS NULL OR role IN ('leader', 'member'));

CREATE INDEX agents_owner_team
    ON agents(user_id, team_id, agent_id)
    WHERE pending = 0 AND retired = 0 AND system = 0 AND team_id IS NOT NULL;
CREATE UNIQUE INDEX agents_team_leader
    ON agents(user_id, team_id)
    WHERE pending = 0 AND retired = 0 AND system = 0 AND team_id IS NOT NULL AND role = 'leader';


-- The effect is keyed by the journal fact. A retry publishes the same answer.
CREATE TABLE agent_decisions (
    source_offset INTEGER PRIMARY KEY,
    request_id TEXT NOT NULL,
    public_outcome TEXT
);
-- A branch retains its disposition for replay. Only pending items are dispatched.
CREATE TABLE agent_operations (
    operation_id TEXT PRIMARY KEY NOT NULL,
    source_offset INTEGER NOT NULL REFERENCES agent_decisions(source_offset),
    sender TEXT NOT NULL,
    recipient TEXT NOT NULL,
    purpose TEXT NOT NULL CHECK (purpose IN ('work','request','return','clarification','answer','update')),
    request_id TEXT NOT NULL,
    target_session TEXT NOT NULL,
    target_generation INTEGER NOT NULL,
    work_id TEXT REFERENCES agent_work(work_id),
    revision INTEGER NOT NULL,
    brief TEXT NOT NULL,
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','admitted','completed','stopped','replaced','failed')),
    admitted_turn TEXT,
    result TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX agent_operations_ready ON agent_operations(source_offset, operation_id) WHERE state='pending';
CREATE INDEX agent_operations_turn ON agent_operations(target_session, target_generation, admitted_turn);
CREATE INDEX agent_operations_request ON agent_operations(request_id, source_offset);
CREATE INDEX agent_operations_work ON agent_operations(work_id, revision) WHERE work_id IS NOT NULL;

PRAGMA user_version = 3;
