//! Execution-owned projection from canonical Agent Turn facts.
//!
//! This module formats bounded Subagent snapshots for Tool results. It owns no
//! lifecycle state and reuses the Agent reducer instead of maintaining an item
//! delta reducer or reading Provider artifacts.

use agent_protocol::ChildSession;
use talos_agent_api::{
    ActiveTurnState, AgentAssistantTextPhase, AgentEventPayload, AgentMessage,
    AgentMessageBlockContent,
};
use talos_error::{TalosError, TalosResult};
use talos_types::{SubagentOutcome, SubagentSnapshot, SubagentUpdate, SubagentUpdateKind};

use super::SubagentService;

const MAX_TERMINAL_OUTPUT_BYTES: usize = 2 * 1024;
impl SubagentService {
    pub(super) async fn snapshot(&self, child: &ChildSession) -> TalosResult<SubagentSnapshot> {
        let id = &child.subagent.session_id;
        if let Some((identity, state)) = self.store.active_turn_state(id).await? {
            return self
                .build_turn_snapshot(child, identity.turn_id, Some(state))
                .await;
        }
        let (_, terminal) = self
            .store
            .terminal_events(id, None, 1)
            .await?
            .pop()
            .ok_or_else(|| missing_turn_state(id))?;
        self.build_turn_snapshot(child, terminal.identity.turn_id, None)
            .await
    }

    pub(super) async fn snapshot_exact(
        &self,
        child: &ChildSession,
        turn_id: &str,
    ) -> TalosResult<SubagentSnapshot> {
        let active_state = self
            .store
            .active_turn_state(&child.subagent.session_id)
            .await?
            .filter(|(identity, _)| identity.turn_id == turn_id)
            .map(|(_, state)| state);
        self.build_turn_snapshot(child, turn_id.to_string(), active_state)
            .await
    }

    async fn build_turn_snapshot(
        &self,
        child: &ChildSession,
        turn_id: String,
        active_state: Option<ActiveTurnState>,
    ) -> TalosResult<SubagentSnapshot> {
        let id = &child.subagent.session_id;
        let identity = talos_agent_api::AgentTurnRef::new(id, &turn_id);
        // The checkpoint already folds bounded pages and upgraded anchors.
        // Read settlement first so a terminal result includes its final messages.
        let terminal = self
            .store
            .settlement(&identity)
            .await?
            .map(|(event, _)| event.payload);
        let checkpoint = self
            .store
            .checkpoint(&identity)
            .await?
            .ok_or_else(|| missing_turn_state(id))?;
        let messages = checkpoint.messages;
        let outcome = build_outcome(active_state.as_ref(), turn_id, terminal, &messages)?;
        Ok(SubagentSnapshot {
            subagent: child.subagent.clone(),
            agent_id: child
                .bound_agent_id
                .clone()
                .unwrap_or_else(|| child.provider_kind.as_str().to_owned()),
            latest_update: latest_update(&messages),
            outcome,
        })
    }
}

fn build_outcome(
    active_state: Option<&ActiveTurnState>,
    turn_id: String,
    terminal: Option<AgentEventPayload>,
    messages: &[AgentMessage],
) -> TalosResult<SubagentOutcome> {
    match terminal {
        Some(AgentEventPayload::TurnCompleted(_)) => {
            let (output, truncated) = bounded_final_answer(messages, MAX_TERMINAL_OUTPUT_BYTES);
            Ok(SubagentOutcome::Completed {
                turn_id,
                output,
                truncated,
            })
        }
        Some(AgentEventPayload::TurnFailed(failed)) => {
            if failed.error.code == talos_error::ErrorCode::Cancelled {
                return Ok(SubagentOutcome::Interrupted { turn_id });
            }
            let (error, truncated) = truncate_utf8(failed.error.message, MAX_TERMINAL_OUTPUT_BYTES);
            Ok(SubagentOutcome::Failed {
                error,
                turn_id,
                truncated,
            })
        }
        _ => match active_state.copied() {
            Some(ActiveTurnState::Running) => Ok(SubagentOutcome::Running { turn_id }),
            Some(ActiveTurnState::WaitingForInput) => {
                Ok(SubagentOutcome::WaitingUserAction { turn_id })
            }
            Some(ActiveTurnState::Cancelling) => Ok(SubagentOutcome::Cancelling { turn_id }),
            None => Err(TalosError::internal(
                "nonterminal Subagent history has no canonical active Turn",
            )),
        },
    }
}

fn latest_update(messages: &[AgentMessage]) -> Option<SubagentUpdate> {
    messages.iter().rev().find_map(|message| {
        message.blocks.iter().rev().find_map(|block| {
            let AgentMessageBlockContent::AssistantText(text) = &block.content else {
                return None;
            };
            let kind = match text.phase {
                AgentAssistantTextPhase::Commentary => SubagentUpdateKind::Commentary,
                AgentAssistantTextPhase::FinalAnswer => SubagentUpdateKind::FinalAnswer,
                AgentAssistantTextPhase::Pending => return None,
            };
            let normalized = text.text.split_whitespace().collect::<Vec<_>>().join(" ");
            if normalized.is_empty() {
                return None;
            }
            let (text, truncated) = truncate_utf8(normalized, MAX_TERMINAL_OUTPUT_BYTES);
            Some(SubagentUpdate {
                kind,
                text,
                truncated,
            })
        })
    })
}

fn bounded_final_answer(messages: &[AgentMessage], max_bytes: usize) -> (String, bool) {
    let mut output = String::new();
    for text in messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| {
            let AgentMessageBlockContent::AssistantText(text) = &block.content else {
                return None;
            };
            (text.phase == AgentAssistantTextPhase::FinalAnswer).then_some(text.text.as_str())
        })
    {
        let separator = usize::from(!output.is_empty());
        if output.len() + separator + text.len() <= max_bytes {
            if separator == 1 {
                output.push('\n');
            }
            output.push_str(text);
            continue;
        }
        let remaining = max_bytes.saturating_sub(output.len());
        if remaining > separator {
            if separator == 1 {
                output.push('\n');
            }
            let available = remaining - separator;
            let mut boundary = available.min(text.len());
            while !text.is_char_boundary(boundary) {
                boundary -= 1;
            }
            output.push_str(&text[..boundary]);
        }
        return (output, true);
    }
    (output, false)
}

fn missing_turn_state(session_id: &str) -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::Conflict,
        format!("subagent '{session_id}' has no turn state"),
    )
}

fn truncate_utf8(value: String, max_bytes: usize) -> (String, bool) {
    if value.len() <= max_bytes {
        return (value, false);
    }
    let mut boundary = max_bytes;
    while !value.is_char_boundary(boundary) {
        boundary -= 1;
    }
    (value[..boundary].to_string(), true)
}
