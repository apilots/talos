use talos_agent_api::{
    AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus, AgentUserContent, AgentUserInput,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::UserActionResponse;

/// Builds one canonical User message from the public Agent input contract.
pub fn completed_agent_user_input(
    turn_id: &str,
    message_id: &str,
    input: AgentUserInput,
    occurred_at: i64,
) -> TalosResult<AgentMessage> {
    completed_message(turn_id, message_id, input.content, occurred_at)
}

/// Builds the canonical User message used to claim one waiting continuation.
pub fn completed_user_action_message(
    turn_id: &str,
    message_id: &str,
    action_id: &str,
    response: UserActionResponse,
    occurred_at: i64,
) -> TalosResult<AgentMessage> {
    completed_message(
        turn_id,
        message_id,
        vec![AgentUserContent::UserActionResponse {
            action_id: action_id.to_string(),
            response,
        }],
        occurred_at,
    )
}

fn completed_message(
    turn_id: &str,
    message_id: &str,
    content: Vec<AgentUserContent>,
    occurred_at: i64,
) -> TalosResult<AgentMessage> {
    if turn_id.trim().is_empty() || message_id.trim().is_empty() || content.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "canonical Agent User message requires identity and content",
        ));
    }
    let blocks = content
        .into_iter()
        .enumerate()
        .map(|(index, content)| AgentMessageBlock {
            block_id: format!("{message_id}_block_{index}"),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(content),
            started_at: occurred_at,
            completed_at: Some(occurred_at),
        })
        .collect();
    Ok(AgentMessage {
        message_id: message_id.to_string(),
        turn_id: turn_id.to_string(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks,
        created_at: occurred_at,
        completed_at: Some(occurred_at),
    })
}

use std::collections::HashSet;
pub fn validate_user_input(input: &AgentUserInput) -> TalosResult<()> {
    let has_text = input.content.iter().any(|item| match item {
        AgentUserContent::Text { text } => !text.trim().is_empty(),
        _ => false,
    });
    let file_ids = input
        .content
        .iter()
        .filter_map(|item| match item {
            AgentUserContent::File { file_id } => Some(file_id),
            _ => None,
        })
        .collect::<Vec<_>>();
    let mut unique_ids = HashSet::with_capacity(file_ids.len());
    if file_ids
        .iter()
        .any(|file_id| file_id.trim().is_empty() || !unique_ids.insert(file_id.as_str()))
    {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "file ids must be non-empty and unique".to_string(),
        ));
    }
    if has_text || !file_ids.is_empty() {
        Ok(())
    } else {
        Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "input must include non-empty text or files".to_string(),
        ))
    }
}

pub fn validate_active_turn_input(input: &AgentUserInput) -> TalosResult<()> {
    validate_user_input(input)?;
    if input.content.iter().any(|item| {
        !matches!(
            item,
            AgentUserContent::Text { .. } | AgentUserContent::File { .. }
        )
    }) {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "active turn input supports only text and files",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "agent_message_tests.rs"]
mod tests;
