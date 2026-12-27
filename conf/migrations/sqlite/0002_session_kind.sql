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

PRAGMA user_version = 2;
