-- Upgrade populates connection-local staging tables before migrating a released Worker.
-- There are no legacy rows to stage in a new Worker.
CREATE TEMP TABLE IF NOT EXISTS turn_log_upgrade (
    event_offset INTEGER PRIMARY KEY,
    body_offset INTEGER NOT NULL,
    body_bytes INTEGER NOT NULL
);

ALTER TABLE agent_events ADD COLUMN body_offset INTEGER NOT NULL DEFAULT 0 CHECK (body_offset >= 0);
ALTER TABLE agent_events ADD COLUMN body_bytes INTEGER NOT NULL DEFAULT 0 CHECK (body_bytes >= 0);
ALTER TABLE agent_events ADD COLUMN event_kind TEXT;
ALTER TABLE agent_events ADD COLUMN message_id TEXT;
ALTER TABLE agent_events ADD COLUMN message_role TEXT;
ALTER TABLE agent_events ADD COLUMN has_title_text INTEGER NOT NULL DEFAULT 0;

UPDATE agent_events SET
    body_offset = (SELECT body_offset FROM temp.turn_log_upgrade WHERE event_offset = agent_events.event_offset),
    body_bytes = (SELECT body_bytes FROM temp.turn_log_upgrade WHERE event_offset = agent_events.event_offset),
    event_kind = CASE json_extract(event_json, '$.payload.type')
        WHEN 'messageStarted' THEN 'messageStarted'
        WHEN 'messageCompleted' THEN 'messageCompleted'
        WHEN 'turnCompleted' THEN 'turnCompleted'
    END,
    message_id = CASE json_extract(event_json, '$.payload.type')
        WHEN 'messageStarted' THEN json_extract(event_json, '$.payload.data.message.messageId')
        WHEN 'messageCompleted' THEN json_extract(event_json, '$.payload.data.messageId')
    END,
    message_role = CASE json_extract(event_json, '$.payload.type')
        WHEN 'messageCompleted' THEN json_extract(event_json, '$.payload.data.role')
    END,
    has_title_text = CASE WHEN json_extract(event_json, '$.payload.type') = 'messageCompleted'
        THEN EXISTS (SELECT 1 FROM json_each(event_json, '$.payload.data.blocks') b
            WHERE json_extract(b.value, '$.content.type') = 'assistantText'
                OR (json_extract(b.value, '$.content.type') = 'userContent'
                    AND json_extract(b.value, '$.content.data.type') = 'text'))
        ELSE 0 END;

DROP TABLE temp.turn_log_upgrade;

CREATE INDEX agent_events_history_messages
    ON agent_events(session_id, generation, turn_id, event_kind, message_id, event_offset)
    WHERE message_id IS NOT NULL;

CREATE TABLE agent_event_tools (
    event_offset INTEGER NOT NULL REFERENCES agent_events(event_offset) ON DELETE CASCADE,
    call_id TEXT NOT NULL,
    is_result INTEGER NOT NULL CHECK (is_result IN (0, 1)),
    successful_tool_name TEXT,
    PRIMARY KEY (event_offset, call_id, is_result)
);

INSERT OR IGNORE INTO agent_event_tools (event_offset, call_id, is_result, successful_tool_name)
SELECT e.event_offset, json_extract(b.value, '$.content.data.callId'),
       json_extract(b.value, '$.content.type') = 'toolResult',
       CASE WHEN json_extract(b.value, '$.content.type') = 'toolResult' THEN json_extract(b.value, '$.content.data.toolName') END
FROM agent_events e, json_each(e.event_json, '$.payload.data.blocks') b
WHERE e.event_kind = 'messageCompleted'
  AND (json_extract(b.value, '$.content.type') = 'toolCall'
       OR (json_extract(b.value, '$.content.type') = 'toolResult' AND json_extract(b.value, '$.content.data.isError') = 0));

ALTER TABLE agent_events DROP COLUMN event_json;

ALTER TABLE sessions ADD COLUMN retired_log_generation INTEGER;
ALTER TABLE sessions ADD COLUMN forked_from_session_id TEXT;
ALTER TABLE sessions ADD COLUMN forked_at_turn_id TEXT;

CREATE TEMP TABLE IF NOT EXISTS turn_checkpoint_upgrade (
    session_id TEXT NOT NULL,
    generation INTEGER NOT NULL,
    turn_id TEXT NOT NULL,
    body_offset INTEGER NOT NULL,
    body_bytes INTEGER NOT NULL,
    PRIMARY KEY (session_id, generation, turn_id)
);
ALTER TABLE turn_checkpoints ADD COLUMN last_sequence INTEGER NOT NULL DEFAULT 0;
ALTER TABLE turn_checkpoints ADD COLUMN metrics_json TEXT NOT NULL DEFAULT '{}';
ALTER TABLE turn_checkpoints ADD COLUMN anchor_offset INTEGER;
ALTER TABLE turn_checkpoints ADD COLUMN anchor_bytes INTEGER;
UPDATE turn_checkpoints AS c SET
    last_sequence = CASE WHEN EXISTS (
        SELECT 1 FROM temp.turn_checkpoint_upgrade u
        WHERE u.session_id=c.session_id AND u.generation=c.generation AND u.turn_id=c.turn_id
    ) THEN json_extract(checkpoint_json, '$.last_sequence') END,
    metrics_json = json_extract(checkpoint_json, '$.metrics'),
    anchor_offset = (SELECT body_offset FROM temp.turn_checkpoint_upgrade u
        WHERE u.session_id=c.session_id AND u.generation=c.generation AND u.turn_id=c.turn_id),
    anchor_bytes = (SELECT body_bytes FROM temp.turn_checkpoint_upgrade u
        WHERE u.session_id=c.session_id AND u.generation=c.generation AND u.turn_id=c.turn_id);
ALTER TABLE turn_checkpoints DROP COLUMN checkpoint_json;
DROP TABLE temp.turn_checkpoint_upgrade;

ALTER TABLE sessions ADD COLUMN log_end INTEGER NOT NULL DEFAULT 0;
UPDATE sessions AS s SET log_end = MAX(
    COALESCE((SELECT body_offset+body_bytes+1 FROM agent_events e
        WHERE e.session_id=s.session_id AND e.generation=s.generation ORDER BY event_offset DESC LIMIT 1), 0),
    COALESCE((SELECT MAX(anchor_offset+anchor_bytes+1) FROM turn_checkpoints c
        WHERE c.session_id=s.session_id AND c.generation=s.generation), 0)
);
