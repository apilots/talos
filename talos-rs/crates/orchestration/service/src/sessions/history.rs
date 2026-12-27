use std::collections::HashMap;
use std::sync::Arc;

use crate::timeline::TimelineEventId;
use crate::TimelineEventService;
use agent_protocol::AgentEventReducer;
use talos_agent_api::{SessionHistoryResponse, SessionHistoryTurn};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::SessionHistorySort;

const MAX_HISTORY_READ_ATTEMPTS: usize = 3;

const DEFAULT_HISTORY_PAGE_SIZE: usize = 100;
const MAX_HISTORY_PAGE_SIZE: usize = 1000;
const HISTORY_CURSOR_PREFIX: &str = "history_";

/// Execution history pagination preserves Timeline IDs and product notices.
///
/// History is reduced only from durable Agent events. It does not merge Kernel
/// artifacts, legacy Timeline items, or transport DTOs into a second history
/// model. Provider context is read exclusively from the execution Store.
#[derive(Clone)]
pub struct SessionHistoryService {
    event_service: Arc<TimelineEventService>,
}

impl SessionHistoryService {
    pub fn new(event_service: Arc<TimelineEventService>) -> Self {
        Self { event_service }
    }

    #[cfg(test)]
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
            if generation != self.event_service.history_generation(session_id).await? {
                if cursor.is_some() {
                    return Err(invalid_history_cursor());
                }
                continue;
            }
            return result.map(|mut page| {
                page.history_generation = Some(generation.unwrap_or_default());
                page
            });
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
            return Ok(empty_page());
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
        let scope = self.event_service.history_source(session_id).await?;
        if sort == SessionHistorySort::Desc {
            terminals.reverse();
        }
        if scope.session_kind == talos_types::SessionKind::Primary {
            let outcome_turn_ids: Vec<String> = terminals
                .iter()
                .filter(|terminal| terminal.notice.is_some())
                .map(|terminal| terminal.identity.turn_id.clone())
                .collect();
            let mut visible_user_messages = self
                .event_service
                .turn_visible_messages(&scope, &outcome_turn_ids, high_water_event_seq)
                .await?;
            let legacy_terminals: Vec<_> = terminals
                .iter()
                .filter(|terminal| terminal.notice.is_none())
                .collect();
            let mut legacy_turns = HashMap::with_capacity(legacy_terminals.len());
            if let Some(first) = legacy_terminals.first() {
                let mut reducer = AgentEventReducer::new(first.identity.clone());
                let mut origin = None;
                let mut index = 0usize;
                let complete = self
                    .event_service
                    .scan_history(&scope, &first.identity, 1, |fact| {
                        let expected = legacy_terminals[index];
                        if fact.event.identity != expected.identity {
                            return Ok(false);
                        }
                        if fact.automation_input.is_some() {
                            origin = fact.automation_input;
                        }
                        if !fact.event.payload.is_terminal() {
                            reducer.apply(fact.event)?;
                            return Ok(false);
                        }
                        if Some(fact.event.sequence) != expected.sequence {
                            return Err(history_changed());
                        }
                        reducer.apply(fact.event.clone())?;
                        #[cfg(test)]
                        self.event_service.probe.checkpoint();
                        let checkpoint = reducer.checkpoint();
                        let mut turn = SessionHistoryTurn::from_terminal(
                            fact.event,
                            expected.event_seq,
                            checkpoint.messages,
                            checkpoint.metrics,
                            origin.take(),
                        )?;
                        turn.session_inputs = fact
                            .history_supplement
                            .map(|capture| capture.session_inputs)
                            .filter(|inputs| !inputs.is_empty());
                        legacy_turns.insert(expected.event_seq, turn);
                        index += 1;
                        let Some(next) = legacy_terminals.get(index) else {
                            return Ok(true);
                        };
                        reducer = AgentEventReducer::new(next.identity.clone());
                        Ok(false)
                    })
                    .await?;
                if !complete {
                    return Err(history_changed());
                }
            }
            for terminal in terminals {
                if let Some(record) = terminal.notice {
                    let talos_agent_api::TimelineEventPayload::SystemNotice(notice) = record.event
                    else {
                        return Err(history_changed());
                    };
                    let messages = visible_user_messages
                        .remove(&terminal.identity.turn_id)
                        .unwrap_or_default();
                    data.push(SessionHistoryTurn::from_primary_outcome(
                        notice,
                        terminal.event_seq,
                        messages,
                    )?);
                } else {
                    let turn = legacy_turns
                        .remove(&terminal.event_seq)
                        .ok_or_else(history_changed)?;
                    data.push(turn);
                }
            }
        } else if let Some(first) = terminals.first() {
            let mut reducer = AgentEventReducer::new(first.identity.clone());
            let mut origin = None;
            let complete = self
                .event_service
                .scan_history(&scope, &first.identity, 1, |fact| {
                    let expected = &terminals[data.len()];
                    if fact.event.identity != expected.identity {
                        return Ok(false);
                    }
                    if fact.automation_input.is_some() {
                        origin = fact.automation_input;
                    }
                    if !fact.event.payload.is_terminal() {
                        reducer.apply(fact.event)?;
                        return Ok(false);
                    }
                    if Some(fact.event.sequence) != expected.sequence {
                        return Err(history_changed());
                    }
                    reducer.apply(fact.event.clone())?;
                    #[cfg(test)]
                    self.event_service.probe.checkpoint();
                    let checkpoint = reducer.checkpoint();
                    let mut turn = SessionHistoryTurn::from_terminal(
                        fact.event,
                        expected.event_seq,
                        checkpoint.messages,
                        checkpoint.metrics,
                        origin.take(),
                    )?;
                    turn.session_inputs = fact
                        .history_supplement
                        .map(|capture| capture.session_inputs)
                        .filter(|inputs| !inputs.is_empty());
                    data.push(turn);
                    let Some(next) = terminals.get(data.len()) else {
                        return Ok(true);
                    };
                    reducer = AgentEventReducer::new(next.identity.clone());
                    Ok(false)
                })
                .await?;
            if !complete {
                return Err(history_changed());
            }
        }
        if sort == SessionHistorySort::Desc {
            data.reverse();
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
            history_generation: None,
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
            .get_event(session_id, event_seq)
            .await?
            .filter(|event| event.identity.session_id == session_id);
        let Some(event) = event else {
            if self
                .event_service
                .history_generation(session_id)
                .await?
                .unwrap_or_default()
                > 0
            {
                return Err(TalosError::new(
                    ErrorCode::EventCursorExpired,
                    "Session history has been cleared.",
                ));
            }
            return Err(invalid_history_cursor());
        };
        if terminal_required && !event.terminal {
            return Err(invalid_history_cursor());
        }
        Ok(())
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
        for turn in turns {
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

fn empty_page() -> SessionHistoryResponse {
    SessionHistoryResponse {
        history_generation: None,
        data: Vec::new(),
        next_cursor: None,
        last_stable_event_id: None,
    }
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
#[path = "history_tests.rs"]
mod tests;
