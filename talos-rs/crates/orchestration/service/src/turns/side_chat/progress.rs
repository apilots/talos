//! Bounded main Session snapshots shared by direct and queued Side input.
use super::{
    super::{tools::visible_message, TurnService},
    no_parent,
};
use agent_protocol::AgentSessionContext;
use std::sync::Arc;
use talos_agent_api::{AgentMessageBlockContent, AgentRunResult};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AgentTurnRef, SessionHistorySort};

impl TurnService {
    /// Read only the root already authorized for this Side or its queue.
    pub(in crate::turns) async fn side_progress(
        &self,
        root: &AgentSessionContext,
        generation: u64,
    ) -> TalosResult<(AgentTurnRef, String)> {
        let id = &root.session_id;
        let events = Arc::new(self.delivery.event_service.with_source(root.clone()));
        let reader = crate::sessions::history::SessionHistoryService::new(events.clone());
        for _ in 0..3 {
            let live = events.read_active_turn(id).await?;
            let history = reader
                .read_sorted(id, None, Some(4), SessionHistorySort::Desc)
                .await?;
            if live.history_generation != Some(generation)
                || history.history_generation != Some(generation)
            {
                return Err(no_parent());
            }
            let latest = history.data.iter().max_by_key(|t| t.completed_event_seq);
            if live.last_completed_event_seq != latest.map_or(0, |t| t.completed_event_seq) {
                continue;
            }
            let parent = live
                .active_turn
                .as_ref()
                .map(|a| &a.active_turn.identity)
                .or_else(|| latest.map(|t| &t.identity))
                .ok_or_else(no_parent)?
                .clone();
            let state = live.active_turn.as_ref().map(|a| {
                if a.pending_input.is_some() {
                    talos_agent_api::ActiveTurnState::WaitingForInput
                } else {
                    a.active_turn.state
                }
            });
            let state = state.map_or_else(|| "idle".to_owned(), |state| format!("{state:?}"));
            let mut lines = Vec::new();
            let mut remaining = talos_tools::tools::session::MAX_SESSION_RESULT_BYTES - 256;
            let mut truncated = history.next_cursor.is_some();
            let mut turns = history.data.iter().collect::<Vec<_>>();
            turns.sort_by_key(|t| std::cmp::Reverse(t.completed_event_seq));
            let recent = live
                .active_turn
                .iter()
                .map(|a| (&a.active_turn.identity, &a.messages))
                .chain(turns.into_iter().map(|t| {
                    (
                        &t.identity,
                        match &t.result {
                            AgentRunResult::Completed(r) => &r.messages,
                            AgentRunResult::Failed(r) => &r.messages,
                        },
                    )
                }));
            'recent: for (turn, messages) in recent {
                for message in messages.iter().rev() {
                    for block in message.blocks.iter().rev() {
                        let line = match &block.content {
                            AgentMessageBlockContent::ToolCall(call) => {
                                format!("Tool started: {}", call.name)
                            }
                            AgentMessageBlockContent::ToolResult(result) => format!(
                                "Tool {}: {}",
                                if result.is_error {
                                    "failed"
                                } else {
                                    "completed"
                                },
                                result.tool_name
                            ),
                            _ => continue,
                        };
                        if line.len() + 1 > remaining {
                            truncated = true;
                            break 'recent;
                        }
                        remaining -= line.len() + 1;
                        lines.push(line);
                    }
                    if let Some(item) = visible_message(turn, message) {
                        let mut line = format!("{:?}: {}", item.role, item.text);
                        if line.len() + 1 > remaining {
                            line.truncate(line.floor_char_boundary(remaining.saturating_sub(1)));
                            lines.push(line);
                            truncated = true;
                            break 'recent;
                        }
                        remaining -= line.len() + 1;
                        lines.push(line);
                    }
                }
            }
            lines.reverse();
            return Ok((
                parent,
                format!(
                    "Snapshot at {}. Current state: {state}. Truncated: {truncated}.\n{}",
                    chrono::Utc::now().to_rfc3339(),
                    lines.join("\n")
                ),
            ));
        }
        Err(TalosError::new(
            ErrorCode::Conflict,
            "Main Session changed during progress read. Try again.",
        ))
    }
}
