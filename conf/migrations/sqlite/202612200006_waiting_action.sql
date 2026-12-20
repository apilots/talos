-- The active binding needs an action ID. The prompt is read from its owner.
ALTER TABLE agent_active_turns ADD COLUMN current_action_id TEXT;
UPDATE agent_active_turns SET current_action_id = (
    SELECT coalesce(json_extract(payload_json,'$.data.actionId'),
                    json_extract(payload_json,'$.data.action.actionId'))
    FROM agent_events WHERE event_seq=agent_active_turns.last_event_seq
) WHERE state='waiting_for_input';
