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
CREATE INDEX agent_decisions_request ON agent_decisions(request_id);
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
    review_work_id TEXT REFERENCES agent_work(work_id) CHECK (review_work_id IS NULL OR purpose='request'),
    revision INTEGER NOT NULL,
    brief TEXT NOT NULL,
    file_ids TEXT CHECK (file_ids IS NULL OR json_type(file_ids)='array'),
    state TEXT NOT NULL DEFAULT 'pending' CHECK (state IN ('pending','admitted','completed','stopped','replaced','failed','detached')),
    admitted_turn TEXT,
    result TEXT,
    created_at INTEGER NOT NULL
);
CREATE INDEX agent_operations_ready ON agent_operations(source_offset, operation_id) WHERE state='pending';
CREATE INDEX agent_operations_detached ON agent_operations(operation_id) WHERE state='detached';
CREATE INDEX agent_operations_group ON agent_operations(source_offset);
CREATE INDEX agent_operations_turn ON agent_operations(target_session, target_generation, admitted_turn);
CREATE INDEX agent_operations_request ON agent_operations(request_id, source_offset);
CREATE INDEX agent_operations_work ON agent_operations(work_id, revision) WHERE work_id IS NOT NULL;
CREATE INDEX agent_operations_review ON agent_operations(review_work_id, revision) WHERE review_work_id IS NOT NULL;

-- Merged identities remain reserved, even after their definitions are removed.
ALTER TABLE agents ADD COLUMN merged_into_agent_id TEXT;
ALTER TABLE agents ADD COLUMN merge_receipt TEXT;
ALTER TABLE agents ADD COLUMN merge_cleanup TEXT;
CREATE INDEX agents_merged_into ON agents(merged_into_agent_id)
    WHERE merged_into_agent_id IS NOT NULL;

-- Resolve inherited roots through every successive owner, preserving the executor.
CREATE VIEW inherited_agent_sessions AS
WITH RECURSIVE owners(executor, owner, user_id) AS (
    SELECT agent_id, merged_into_agent_id, user_id FROM agents
     WHERE pending=0 AND merged_into_agent_id IS NOT NULL
    UNION
    SELECT o.executor, a.merged_into_agent_id, o.user_id FROM owners o
      JOIN agents a ON a.agent_id=o.owner AND a.user_id=o.user_id AND a.pending=0
     WHERE a.merged_into_agent_id IS NOT NULL
)
SELECT r.session_id, o.owner, o.user_id FROM owners o
 JOIN agents a ON a.agent_id=o.owner AND a.user_id=o.user_id AND a.pending=0 AND a.retired=0
 JOIN agent_session_roots r ON r.agent_id=o.executor;

-- Preserve activation provenance after moving the live definition.
CREATE TABLE inherited_routine_history (
    session_id TEXT NOT NULL,
    definition_id TEXT NOT NULL,
    activation_turn_id TEXT,
    activation_call_id TEXT,
    latest_turn_id TEXT,
    PRIMARY KEY(session_id, definition_id)
);

-- Dispatch and journal admission must authorize the same live target.
CREATE VIEW eligible_agent_deliveries AS
    SELECT o.operation_id,o.request_id,o.sender,o.recipient,b.user_id,o.purpose,
           o.target_session,o.target_generation,o.work_id,w.project_id,o.revision,o.brief,o.file_ids,o.created_at
    FROM agent_operations o JOIN agent_session_roots r ON r.session_id=o.target_session
    JOIN agents b ON b.agent_id=o.recipient AND b.pending=0 AND b.retired=0
    JOIN agents a ON a.agent_id=o.sender AND a.pending=0 AND a.retired=0
    JOIN execution_events e ON e.event_offset=o.source_offset
    JOIN sessions s ON s.session_key=e.session_id AND s.generation=e.generation AND NOT s.retired
    LEFT JOIN agent_work w ON w.work_id=o.work_id
    LEFT JOIN agent_work reviewed ON reviewed.work_id=o.review_work_id
    LEFT JOIN sessions t ON t.session_key=o.target_session
    WHERE o.state='pending' AND e.settled
      AND r.writable AND r.agent_id=b.agent_id AND a.user_id=b.user_id AND a.user_id=s.user_id
      AND (a.agent_id=b.agent_id OR a.team_id=b.team_id)
      AND COALESCE(t.generation,0)=o.target_generation AND NOT COALESCE(t.retired,0)
      AND (o.review_work_id IS NULL OR (reviewed.owner_id=o.sender AND reviewed.revision=o.revision AND reviewed.outcome IS NOT NULL))
      AND (o.work_id IS NULL OR (w.revision=o.revision AND w.current_root=o.target_session));

PRAGMA user_version = 3;
