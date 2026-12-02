use talos_agent_api::{
    AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
    AgentUserContent,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::UserActionState;

pub(crate) fn validate_request(
    messages: &[AgentMessage],
    block: &AgentMessageBlock,
) -> TalosResult<()> {
    let AgentMessageBlockContent::UserAction(action) = &block.content else {
        return Ok(());
    };
    if action.state != UserActionState::Pending
        || messages
            .iter()
            .flat_map(|message| &message.blocks)
            .any(|block| {
                matches!(&block.content, AgentMessageBlockContent::UserAction(existing)
                if existing.action_id == action.action_id)
            })
    {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "A live User action requires a unique pending identity within its Turn.",
        ));
    }
    Ok(())
}

/// Called under the admission reservation lock, before any reply becomes durable.
pub(crate) fn validate_response(
    messages: &[AgentMessage],
    input: &AgentMessage,
) -> TalosResult<()> {
    for block in &input.blocks {
        let AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
            action_id,
            response,
        }) = &block.content
        else {
            continue;
        };
        let action = messages
            .iter()
            .flat_map(|message| &message.blocks)
            .find_map(|block| match &block.content {
                AgentMessageBlockContent::UserAction(action)
                    if action.action_id == *action_id
                        && action.state == UserActionState::Pending
                        && block.status == AgentMessageBlockStatus::Running =>
                {
                    Some(action)
                }
                _ => None,
            })
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::Conflict,
                    "The live User action is no longer pending in this Turn.",
                )
            })?;
        action.params.validate_response(response)?;
    }
    Ok(())
}

/// The canonical User message is the acceptance fact; no second action journal exists.
pub(crate) fn accept_response(messages: &mut [AgentMessage], action_ids: &[String]) {
    for block in messages.iter_mut().flat_map(|message| &mut message.blocks) {
        match &mut block.content {
            AgentMessageBlockContent::UserAction(action)
                if action_ids.contains(&action.action_id) =>
            {
                action.state = UserActionState::ResponseAccepted;
            }
            _ => {}
        }
    }
}
