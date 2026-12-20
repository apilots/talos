use super::*;
pub(super) async fn bind_input(
    tx: &mut dyn StorageTransaction,
    turn: &AgentTurnRef,
    origin: &AutomationTurnOrigin,
    message: &str,
) -> TalosResult<()> {
    if !tx.exists("SELECT event_seq FROM visible_agent_events WHERE session_id=? AND turn_id=? AND json_extract(payload_json,'$.type')='messageCompleted' AND json_extract(payload_json,'$.data.messageId')=? AND json_extract(payload_json,'$.data.role')='user'", &[&turn.session_id, &turn.turn_id, message]).await? {
        return Err(missing());
    }
    let row = tx.query_opt("SELECT automation_origin_json,automation_input_message_id,delivery_input FROM visible_agent_events WHERE session_id=? AND turn_id=? AND sequence=1", &[&turn.session_id, &turn.turn_id]).await?.ok_or_else(missing)?;
    if row.get_string("delivery_input").is_some() {
        return Err(conflict());
    }
    if let Some(raw) = row.get_string("automation_origin_json") {
        return if decode_json::<AutomationTurnOrigin>(&raw, "automation data")? == *origin
            && row.get_string("automation_input_message_id").as_deref() == Some(message)
        {
            Ok(())
        } else {
            Err(conflict())
        };
    }
    tx.execute("UPDATE agent_events SET automation_origin_json=?,automation_input_message_id=? WHERE event_seq=(SELECT event_seq FROM visible_agent_events WHERE session_id=? AND turn_id=? AND sequence=1 AND automation_origin_json IS NULL)", &[&encode_json(origin, "automation data")?, message, &turn.session_id, &turn.turn_id]).await?;
    Ok(())
}
/// Replay records accepted versions without re-admitting work or undoing newer controls.
pub(crate) async fn bind_replayed_admission_origin(
    tx: &mut dyn StorageTransaction,
    turn: &AgentTurnRef,
    origin: &AutomationTurnOrigin,
    message_id: &str,
) -> TalosResult<()> {
    bind_input(tx, turn, origin, message_id).await
}
