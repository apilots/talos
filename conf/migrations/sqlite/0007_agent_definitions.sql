-- Definitions are local product state. Preserve historical bindings without
-- importing executable definitions or temporary name claims from older builds.
DROP VIEW eligible_agent_deliveries;
DROP VIEW inherited_agent_sessions;
DROP VIEW agent_session_roots;
ALTER TABLE agents RENAME TO previous_agents;

CREATE TABLE agents (
    agent_id TEXT PRIMARY KEY NOT NULL,
    user_id TEXT NOT NULL DEFAULT '',
    conversation_session_id TEXT,
    name TEXT NOT NULL DEFAULT '',
    description TEXT NOT NULL DEFAULT '',
    enabled INTEGER NOT NULL DEFAULT 1 CHECK (enabled IN (0, 1)),
    provider_kind TEXT NOT NULL DEFAULT 'kernel',
    team_id TEXT REFERENCES agent_teams(team_id),
    role TEXT CHECK (role IS NULL OR role IN ('leader', 'member')),
    merged_into_agent_id TEXT,
    merge_receipt TEXT,
    system INTEGER NOT NULL DEFAULT 0 CHECK (system IN (0, 1)),
    retired INTEGER NOT NULL DEFAULT 0 CHECK (retired IN (0, 1)),
    created_at INTEGER NOT NULL DEFAULT 0,
    updated_at INTEGER NOT NULL DEFAULT 0,
    shape TEXT,
    color TEXT,
    file_id TEXT,
    model_selection TEXT,
    revision INTEGER NOT NULL DEFAULT 0,
    CHECK (
        revision = 0
        OR (
            user_id <> ''
            AND (
                (coalesce(file_id, '') = '' AND coalesce(shape, '') <> '' AND coalesce(color, '') <> '')
                OR (coalesce(file_id, '') <> '' AND coalesce(shape, '') = '' AND coalesce(color, '') = '')
            )
        )
    )
);

INSERT INTO agents(retired,agent_id,user_id,conversation_session_id,system,created_at,updated_at,shape,color,file_id,model_selection,revision,team_id,role,merged_into_agent_id,merge_receipt)
SELECT 1,agent_id,user_id,conversation_session_id,system,created_at,updated_at,shape,color,file_id,model_selection,revision,team_id,role,merged_into_agent_id,merge_receipt
FROM previous_agents WHERE pending=0;
DROP TABLE previous_agents;

CREATE UNIQUE INDEX active_agent_names ON agents(lower(name))
    WHERE retired=0 AND system=0 AND name<>'';
CREATE UNIQUE INDEX agent_conversation_session ON agents(conversation_session_id)
    WHERE conversation_session_id IS NOT NULL;
CREATE INDEX agents_owner_team
    ON agents(user_id, team_id, agent_id)
    WHERE retired = 0 AND system = 0 AND team_id IS NOT NULL;

CREATE UNIQUE INDEX agents_team_leader
    ON agents(user_id, team_id)
    WHERE retired = 0 AND system = 0 AND team_id IS NOT NULL AND role = 'leader';

CREATE INDEX agents_merged_into ON agents(merged_into_agent_id)
    WHERE merged_into_agent_id IS NOT NULL;

CREATE VIEW agent_session_roots AS
    SELECT conversation_session_id AS session_id, agent_id, 'primary' AS kind,
           retired = 0 AS writable, NULL AS project_id
      FROM agents WHERE conversation_session_id IS NOT NULL
    UNION ALL
    SELECT r.session_id, r.agent_id, 'work',
           w.current_root = r.session_id AND w.owner_id = r.agent_id AND a.retired = 0,
           w.project_id
      FROM agent_work_roots r JOIN agent_work w USING (work_id)
      JOIN agents a ON a.agent_id = r.agent_id;

CREATE VIEW inherited_agent_sessions AS
WITH RECURSIVE owners(executor, owner, user_id) AS (
    SELECT agent_id, merged_into_agent_id, user_id FROM agents
     WHERE merged_into_agent_id IS NOT NULL
    UNION
    SELECT o.executor, a.merged_into_agent_id, o.user_id FROM owners o
      JOIN agents a ON a.agent_id=o.owner AND a.user_id=o.user_id
     WHERE a.merged_into_agent_id IS NOT NULL
)
SELECT r.session_id, o.owner, o.user_id FROM owners o
 JOIN agents a ON a.agent_id=o.owner AND a.user_id=o.user_id AND a.retired=0
 JOIN agent_session_roots r ON r.agent_id=o.executor;

CREATE VIEW eligible_agent_deliveries AS
    SELECT o.operation_id,o.request_id,o.sender,o.recipient,b.user_id,o.purpose,
           o.target_session,o.target_generation,o.work_id,w.project_id,o.revision,o.brief,o.file_ids,o.created_at
    FROM agent_operations o JOIN agent_session_roots r ON r.session_id=o.target_session
    JOIN agents b ON b.agent_id=o.recipient AND b.retired=0
    JOIN agents a ON a.agent_id=o.sender AND a.retired=0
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

PRAGMA user_version = 7;
