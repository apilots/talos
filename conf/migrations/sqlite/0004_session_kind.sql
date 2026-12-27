-- Restore authoritative sessions.kind and Primary legacy visibility offset.

ALTER TABLE sessions
    ADD COLUMN kind TEXT NOT NULL DEFAULT 'standard'
    CHECK (kind IN ('standard', 'primary', 'work'));

ALTER TABLE sessions
    ADD COLUMN primary_legacy_offset INTEGER NOT NULL DEFAULT 0;

-- A child may only exist in the execution directory. Both sources must agree.
CREATE TEMP TABLE upgrade_roots (
    child TEXT PRIMARY KEY,
    root TEXT NOT NULL CHECK (child <> root)
);

INSERT INTO upgrade_roots
    SELECT session_key, tree_root_session_id FROM sessions WHERE tree_root_session_id IS NOT NULL
    UNION SELECT session_id, root_id FROM child_sessions;

-- Reject orphan roots, nested roots and fixed conversations registered as children.
INSERT INTO upgrade_roots
    SELECT child, child FROM upgrade_roots u
    WHERE NOT EXISTS (SELECT 1 FROM sessions WHERE session_key=u.root)
       OR EXISTS (SELECT 1 FROM upgrade_roots WHERE child=u.root)
       OR EXISTS (SELECT 1 FROM agents WHERE pending=0 AND conversation_session_id=u.child);

UPDATE sessions SET kind='primary'
WHERE session_key IN (
    SELECT conversation_session_id FROM agents WHERE pending=0
);
UPDATE sessions SET kind='primary'
WHERE session_key IN (
    SELECT child FROM upgrade_roots JOIN sessions ON session_key=root WHERE kind='primary'
);
DROP TABLE upgrade_roots;

-- Record the pre-upgrade execution offset once for each Primary root.
UPDATE sessions
SET primary_legacy_offset = COALESCE(
    (
        SELECT MAX(e.event_offset)
        FROM execution_events e
        WHERE e.session_id = sessions.session_key
          AND e.generation = sessions.generation
    ),
    0
)
WHERE kind = 'primary'
  AND tree_root_session_id IS NULL
  AND NOT EXISTS (
      SELECT 1 FROM child_sessions c WHERE c.session_id = sessions.session_key
  );

-- Backfill session_kind in saved execution bindings (including cleared bindings) and automation contexts.
UPDATE sessions
SET binding_json = json_set(binding_json, '$.session_kind', kind)
WHERE binding_json IS NOT NULL;

UPDATE automation_sessions
SET context_json = json_set(
    context_json,
    '$.session.session_kind',
    COALESCE(
        (SELECT s.kind FROM sessions s WHERE s.session_key = automation_sessions.session_id),
        CASE
            WHEN EXISTS (
                SELECT 1 FROM agents a
                WHERE a.pending = 0
                  AND a.conversation_session_id = automation_sessions.session_id
            ) THEN 'primary'
            ELSE 'standard'
        END
    )
);


-- Each delivery may continue on a new root after a merge. Retain the executor
-- on the original root so that archive access never changes its provenance.
CREATE TABLE agent_work (
    work_id TEXT PRIMARY KEY NOT NULL,
    owner_id TEXT NOT NULL,
    request_id TEXT NOT NULL,
    current_root TEXT UNIQUE,
    project_id TEXT,
    title TEXT,
    objective TEXT NOT NULL,
    revision INTEGER NOT NULL DEFAULT 1 CHECK (revision > 0),
    outcome TEXT,
    updated_at INTEGER NOT NULL
);
CREATE INDEX agent_work_owner ON agent_work(owner_id, updated_at DESC, work_id);

CREATE TABLE agent_work_roots (
    session_id TEXT PRIMARY KEY NOT NULL,
    work_id TEXT NOT NULL REFERENCES agent_work(work_id),
    agent_id TEXT NOT NULL
);
CREATE INDEX agent_work_history ON agent_work_roots(work_id);

-- One lookup for first admission, catalog hydration and command replay.
CREATE VIEW agent_session_roots AS
    SELECT conversation_session_id AS session_id, agent_id, 'primary' AS kind,
           retired = 0 AS writable, NULL AS project_id
      FROM agents WHERE pending = 0 AND conversation_session_id IS NOT NULL
    UNION ALL
    SELECT r.session_id, r.agent_id, 'work',
           w.current_root = r.session_id AND w.owner_id = r.agent_id AND a.retired = 0,
           w.project_id
      FROM agent_work_roots r JOIN agent_work w USING (work_id)
      JOIN agents a ON a.agent_id = r.agent_id AND a.pending = 0;

-- Both the public Timeline and the catalog count only user-authored admissions.
CREATE VIEW primary_user_inputs AS
    SELECT e.event_offset, e.session_id, e.generation, e.turn_id
      FROM execution_events e
     WHERE e.event_kind = 'messageCompleted'
AND e.message_role = 'user'
AND EXISTS(
    SELECT 1 FROM turn_admissions a
    WHERE a.session_id = e.session_id
      AND a.generation = e.generation
      AND a.turn_id = e.turn_id
      AND e.event_offset BETWEEN a.first_offset AND a.last_offset
      AND json_extract(a.request_json, '$.type') IN ('run', 'input')
      AND json_extract(a.request_json, '$.params.agent_origin') IS NULL
      AND json_extract(a.request_json, '$.params.automation_origin') IS NULL
      AND json_extract(a.request_json, '$.params.session_input') IS NULL
);

PRAGMA user_version = 4;
