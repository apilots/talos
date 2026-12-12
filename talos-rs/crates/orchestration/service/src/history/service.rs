use std::collections::HashMap;
use std::sync::Arc;

use crate::timeline::TimelineEventId;
use crate::TimelineEventService;
use talos_agent_api::{
    AgentEventPayload, AgentRunFailure, AgentRunOutput, AgentRunResult, SessionHistoryResponse,
    SessionHistoryTurn,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::SessionHistorySort;

const MAX_HISTORY_READ_ATTEMPTS: usize = 3;

const DEFAULT_HISTORY_PAGE_SIZE: usize = 100;
const MAX_HISTORY_PAGE_SIZE: usize = 1000;
const HISTORY_CURSOR_PREFIX: &str = "history_";

/// Product-owned Session history view for display and local historical reads.
///
/// History is reduced only from durable Agent events. It does not merge Kernel
/// artifacts, legacy Timeline items, or transport DTOs into a second history
/// model. Provider context is read exclusively from the Worker's execution Store.
#[derive(Clone)]
pub struct SessionHistoryService {
    event_service: Arc<TimelineEventService>,
}

impl SessionHistoryService {
    pub(crate) fn supports_history_supplements(&self) -> bool {
        self.event_service.supports_history_supplements()
    }
    pub(crate) async fn read_terminal_history_supplement(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
    ) -> TalosResult<Option<talos_agent_api::trajectory::SessionHistorySupplement>> {
        self.event_service
            .read_terminal_history_supplement(identity)
            .await
    }
    pub(crate) async fn read_execution_payload(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
        payload_id: &str,
    ) -> TalosResult<Option<String>> {
        self.event_service
            .read_execution_payload(identity, payload_id)
            .await
    }
    pub fn new(event_service: Arc<TimelineEventService>) -> Self {
        Self { event_service }
    }

    pub async fn read(
        &self,
        session_id: &str,
        cursor: Option<&str>,
        limit: Option<usize>,
    ) -> TalosResult<SessionHistoryResponse> {
        self.read_sorted(session_id, cursor, limit, SessionHistorySort::Asc)
            .await
    }

    pub async fn read_sorted(
        &self,
        session_id: &str,
        cursor: Option<&str>,
        limit: Option<usize>,
        sort: SessionHistorySort,
    ) -> TalosResult<SessionHistoryResponse> {
        for _ in 0..MAX_HISTORY_READ_ATTEMPTS {
            let generation = self.event_service.history_generation(session_id).await?;
            let result = self.read_page(session_id, cursor, limit, sort).await;
            if generation == self.event_service.history_generation(session_id).await? {
                return result;
            }
            // A cursor belongs to its original generation and cannot restart at a new cut.
            if cursor.is_some() {
                return Err(invalid_history_cursor());
            }
        }
        Err(history_changed())
    }

    async fn read_page(
        &self,
        session_id: &str,
        cursor: Option<&str>,
        limit: Option<usize>,
        sort: SessionHistorySort,
    ) -> TalosResult<SessionHistoryResponse> {
        let page_size = limit
            .unwrap_or(DEFAULT_HISTORY_PAGE_SIZE)
            .clamp(1, MAX_HISTORY_PAGE_SIZE);
        let (high_water_event_seq, after_event_seq) = match cursor {
            Some(cursor) => {
                let parsed = parse_history_cursor(cursor, sort)?;
                self.validate_cursor_event(session_id, parsed.0, false)
                    .await?;
                parsed
            }
            None => (
                self.event_service
                    .latest_event_id(session_id)
                    .await?
                    .map(|event_id| event_id.event_seq())
                    .transpose()?
                    .unwrap_or_default(),
                0,
            ),
        };
        if after_event_seq > high_water_event_seq {
            return Err(invalid_history_cursor());
        }
        if high_water_event_seq == 0 {
            return Ok(SessionHistoryResponse {
                data: Vec::new(),
                next_cursor: None,
                last_stable_event_id: None,
            });
        }
        if after_event_seq > 0 {
            self.validate_cursor_event(session_id, after_event_seq, true)
                .await?;
        }

        let mut terminals = match sort {
            SessionHistorySort::Asc => {
                self.event_service
                    .list_terminal_events_after(
                        session_id,
                        after_event_seq,
                        Some(high_water_event_seq),
                        page_size + 1,
                    )
                    .await?
            }
            SessionHistorySort::Desc => {
                let before = if after_event_seq > 0 {
                    Some(after_event_seq)
                } else {
                    high_water_event_seq.checked_add(1)
                };
                let mut terminals = self
                    .event_service
                    .list_latest_terminal_events(session_id, before, page_size + 1)
                    .await?;
                terminals.reverse();
                terminals
            }
        };
        let has_next_page = terminals.len() > page_size;
        let preceding_event_seq = match sort {
            SessionHistorySort::Asc => after_event_seq,
            SessionHistorySort::Desc => terminals.get(page_size).map_or(0, |event| event.event_seq),
        };
        terminals.truncate(page_size);
        let next_cursor = has_next_page
            .then(|| {
                terminals
                    .last()
                    .map(|event| format_history_cursor(high_water_event_seq, event.event_seq, sort))
            })
            .flatten();
        let last_stable_event_seq = terminals.iter().map(|event| event.event_seq).max();
        let last_stable_event_id =
            last_stable_event_seq.map(|seq| TimelineEventId::from_seq(seq).to_string());
        let mut data = Vec::with_capacity(terminals.len());
        for terminal in terminals {
            data.push(self.reduce_terminal(terminal).await?);
        }
        self.attach_notices(&mut data, high_water_event_seq).await?;
        if let Some(through) = last_stable_event_seq {
            let mut unadmitted = self
                .event_service
                .unadmitted_placement_notices(
                    session_id,
                    preceding_event_seq,
                    through,
                    high_water_event_seq,
                )
                .await?
                .into_iter()
                .peekable();
            let attach = |turn: &mut SessionHistoryTurn| {
                while let Some(notice) =
                    unadmitted.next_if(|event| event.event_seq < turn.completed_event_seq)
                {
                    turn.preceding_notices.push(notice);
                }
                turn.preceding_notices.sort_by_key(|event| event.event_seq);
            };
            match sort {
                SessionHistorySort::Asc => data.iter_mut().for_each(attach),
                SessionHistorySort::Desc => data.iter_mut().rev().for_each(attach),
            }
        }
        Ok(SessionHistoryResponse {
            data,
            next_cursor,
            last_stable_event_id,
        })
    }

    async fn validate_cursor_event(
        &self,
        session_id: &str,
        event_seq: i64,
        terminal_required: bool,
    ) -> TalosResult<()> {
        let event = self
            .event_service
            .get_event(event_seq)
            .await?
            .filter(|event| event.event.identity().session_id == session_id)
            .ok_or_else(invalid_history_cursor)?;
        if terminal_required
            && !matches!(
                event.event.agent_event().map(|event| &event.payload),
                Some(AgentEventPayload::TurnCompleted(_) | AgentEventPayload::TurnFailed(_))
            )
        {
            return Err(invalid_history_cursor());
        }
        Ok(())
    }

    async fn reduce_terminal(
        &self,
        terminal: talos_agent_api::TimelineEvent,
    ) -> TalosResult<SessionHistoryTurn> {
        let checkpoint = self
            .event_service
            .turn_checkpoint(terminal.event.identity(), terminal.event_seq)
            .await?;
        self.reduce_checkpoint(&terminal, checkpoint)
    }

    /// Enrich only returned Turns, never the pagination lookahead, at one shared high water.
    async fn attach_notices(
        &self,
        turns: &mut [SessionHistoryTurn],
        high_water: i64,
    ) -> TalosResult<()> {
        if turns.is_empty() {
            return Ok(());
        }
        let identities: Vec<_> = turns.iter().map(|turn| turn.identity.clone()).collect();
        let mut notices = HashMap::<_, Vec<_>>::new();
        for event in self
            .event_service
            .turn_notices(&identities, high_water)
            .await?
        {
            let identity = event.event.identity();
            notices
                .entry((identity.session_id.clone(), identity.turn_id.clone()))
                .or_default()
                .push(event);
        }
        let mut origins = self.event_service.read_input_origins(&identities).await?;
        for turn in turns {
            turn.automation_input = origins.remove(&(
                turn.identity.session_id.clone(),
                turn.identity.turn_id.clone(),
            ));
            let turn_notices = notices
                .remove(&(
                    turn.identity.session_id.clone(),
                    turn.identity.turn_id.clone(),
                ))
                .unwrap_or_default();
            (turn.preceding_notices, turn.notices) = turn_notices.into_iter().partition(|event| {
                matches!(&event.event, talos_agent_api::TimelineEventPayload::SystemNotice(notice)
                    if matches!(notice.notice.content, talos_agent_api::SystemNoticeContent::GitPlacement(_)))
            });
        }
        Ok(())
    }

    fn reduce_checkpoint(
        &self,
        terminal: &talos_agent_api::TimelineEvent,
        checkpoint: agent_protocol::AgentRunCheckpoint,
    ) -> TalosResult<SessionHistoryTurn> {
        let event = terminal
            .event
            .agent_event()
            .ok_or_else(|| TalosError::internal("History completion must be an Agent event."))?;
        let result = match &event.payload {
            AgentEventPayload::TurnCompleted(completion) => {
                AgentRunResult::Completed(AgentRunOutput {
                    messages: checkpoint.messages,
                    metrics: checkpoint.metrics,
                    completion: completion.clone(),
                })
            }
            AgentEventPayload::TurnFailed(failure) => AgentRunResult::Failed(AgentRunFailure {
                messages: checkpoint.messages,
                metrics: checkpoint.metrics,
                failure: failure.clone(),
            }),
            _ => {
                return Err(TalosError::internal(
                    "history terminal event is not terminal",
                ))
            }
        };
        Ok(SessionHistoryTurn {
            automation_input: None,
            identity: terminal.event.identity().clone(),
            result,
            preceding_notices: Vec::new(),
            notices: Vec::new(),
            completed_event_seq: terminal.event_seq,
            completed_at: event.occurred_at,
        })
    }
}

fn format_history_cursor(
    high_water_event_seq: i64,
    after_event_seq: i64,
    sort: SessionHistorySort,
) -> String {
    let prefix = cursor_prefix(sort);
    format!("{prefix}{high_water_event_seq}_{after_event_seq}")
}

fn cursor_prefix(sort: SessionHistorySort) -> &'static str {
    match sort {
        SessionHistorySort::Asc => HISTORY_CURSOR_PREFIX,
        SessionHistorySort::Desc => "history_desc_",
    }
}

fn parse_history_cursor(cursor: &str, sort: SessionHistorySort) -> TalosResult<(i64, i64)> {
    let raw = cursor
        .strip_prefix(cursor_prefix(sort))
        .ok_or_else(invalid_history_cursor)?;
    let (high_water, after) = raw.split_once('_').ok_or_else(invalid_history_cursor)?;
    let high_water = high_water
        .parse::<i64>()
        .map_err(|_| invalid_history_cursor())?;
    let after = after.parse::<i64>().map_err(|_| invalid_history_cursor())?;
    if high_water <= 0 || after < 0 {
        return Err(invalid_history_cursor());
    }
    Ok((high_water, after))
}

fn history_changed() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Session history changed repeatedly while reading.",
    )
}

fn invalid_history_cursor() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, "invalid Session history cursor")
}

#[cfg(test)]
#[path = "service_tests.rs"]
mod tests;
