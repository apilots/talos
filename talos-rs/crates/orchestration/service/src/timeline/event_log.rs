use agent_protocol::SessionTimelineRequest as Query;
use std::sync::Arc;

use talos_agent_api::{AgentTurnRef, TimelineEvent};
use talos_error::{ErrorCode, TalosError, TalosResult};
#[cfg(test)]
use talos_store::session::AgentActiveTurnRecord;
use talos_store::session::{AgentEventRecord, AgentExecutionStore};
use tokio::sync::broadcast;

use super::{mapping::map_timeline_record, TimelineEventId};

const MAX_TIMELINE_READ_LIMIT: usize = 10_000;

/// Service-owned read and publication boundary for committed Agent facts.
/// The owning Worker supplies both history and active state.
#[derive(Clone)]
pub struct TimelineEventService {
    pub(crate) sessions: Option<Arc<crate::session::SessionService>>,
    pub(crate) source: Option<(
        Arc<dyn talos_coordinator::AgentCoordinator>,
        agent_protocol::AgentSessionContext,
    )>,
    pub(super) execution_store: Arc<dyn AgentExecutionStore>,
    live_tx: broadcast::Sender<TimelineEvent>,
    pub(super) active_tx: broadcast::Sender<talos_agent_api::SessionActiveTurnChangedNotification>,
}

impl TimelineEventService {
    pub(crate) async fn history_generation(&self, session_id: &str) -> TalosResult<Option<u64>> {
        self.execution_store.history_generation(session_id).await
    }

    pub fn new(execution_store: Arc<dyn AgentExecutionStore>) -> Self {
        Self {
            source: None,
            sessions: None,
            execution_store,
            live_tx: broadcast::channel(1_024).0,
            active_tx: broadcast::channel(128).0,
        }
    }

    pub async fn list_events_after(
        &self,
        session_id: &str,
        after_event_id: Option<&TimelineEventId>,
        limit: usize,
    ) -> TalosResult<Vec<TimelineEvent>> {
        let after_event_seq = match after_event_id {
            Some(event_id) => {
                let event_seq = event_id.event_seq()?;
                let cursor_event = self
                    .get_event(event_seq)
                    .await?
                    .ok_or_else(expired_cursor_error)?;
                if cursor_event.identity.session_id != session_id {
                    return Err(TalosError::new(
                        ErrorCode::InvalidCursor,
                        "timeline cursor belongs to another Session",
                    ));
                }
                Some(event_seq)
            }
            None => None,
        };
        self.committed_events_after(session_id, after_event_seq.unwrap_or_default(), limit)
            .await
    }

    pub(super) async fn committed_events_after(
        &self,
        session_id: &str,
        consumed: i64,
        limit: usize,
    ) -> TalosResult<Vec<TimelineEvent>> {
        let limit = limit.clamp(1, MAX_TIMELINE_READ_LIMIT);
        if let Some((coordinator, scope)) = &self.source {
            let positions = if self.sessions.is_some() {
                self.positions(
                    session_id,
                    Query {
                        after: Some(consumed),
                        limit: Some(limit as u32),
                        ..Default::default()
                    },
                )
                .await?
            } else {
                #[cfg(not(test))]
                return Err(expired_cursor_error());
                #[cfg(test)]
                self.execution_store
                    .timeline_positions(Some(session_id), consumed, limit)
                    .await?
            };
            return self
                .read_replay_bodies((coordinator.as_ref(), scope), positions)
                .await;
        }
        #[cfg(not(test))]
        return Err(expired_cursor_error());
        #[cfg(test)]
        Ok(self
            .execution_store
            .list_timeline_events_after(session_id, consumed, limit)
            .await?
            .into_iter()
            .map(map_timeline_record)
            .collect())
    }

    /// Reduce canonical facts through an exact durable Turn tail for history or recovery.
    #[cfg(test)]
    pub(crate) async fn fixture_event(&self, seq: i64) -> TalosResult<talos_agent_api::AgentEvent> {
        self.execution_store
            .get_agent_event(seq)
            .await?
            .map(|record| record.event)
            .ok_or_else(expired_cursor_error)
    }
    #[cfg(test)]
    pub(crate) async fn turn_checkpoint(
        &self,
        identity: &AgentTurnRef,
        through_event_seq: i64,
    ) -> TalosResult<agent_protocol::AgentRunCheckpoint> {
        Ok(self
            .turn_checkpoint_with_pending(identity, through_event_seq)
            .await?
            .0)
    }

    pub(super) async fn turn_checkpoint_with_pending(
        &self,
        identity: &AgentTurnRef,
        through_event_seq: i64,
    ) -> TalosResult<(
        agent_protocol::AgentRunCheckpoint,
        Option<talos_agent_api::AgentPendingInput>,
    )> {
        let mut pending_input = None;
        let mut reducer = agent_protocol::AgentEventReducer::new(identity.clone());
        let mut apply = |event: talos_agent_api::AgentEvent| {
            if let talos_agent_api::AgentEventPayload::WaitingForInput(pending) = &event.payload {
                pending_input = Some(pending.clone());
            }
            reducer.apply(event)
        };
        if let Some((coordinator, scope)) = &self.source {
            let sequence = self
                .get_event(through_event_seq)
                .await?
                .filter(|row| &row.identity == identity)
                .and_then(|row| row.sequence)
                .ok_or_else(|| TalosError::internal("Active Turn position is missing."))?;
            let complete = self
                .scan_history((coordinator.as_ref(), scope), identity, 1, |fact| {
                    if fact.event.identity != *identity {
                        return Ok(false);
                    }
                    let at_tail = fact.event.sequence == sequence;
                    apply(fact.event)?;
                    Ok(at_tail)
                })
                .await?;
            if !complete {
                return Err(TalosError::new(
                    ErrorCode::EventCursorExpired,
                    "Active Turn is no longer available.",
                ));
            }
        } else {
            #[cfg(not(test))]
            return Err(expired_cursor_error());
            #[cfg(test)]
            super::turn_events::scan_turn_events_through(
                self.execution_store.as_ref(),
                identity,
                through_event_seq,
                |record| apply(record.event),
            )
            .await?;
        }
        Ok((reducer.into_checkpoint(), pending_input))
    }

    pub async fn latest_event_id(&self, session_id: &str) -> TalosResult<Option<TimelineEventId>> {
        #[cfg(test)]
        if self.sessions.is_none() {
            return {
                self.execution_store
                    .get_latest_timeline_event_seq(session_id)
                    .await
                    .map(|event_seq| event_seq.map(TimelineEventId::from_seq))
            };
        }

        Ok(self
            .timeline(
                session_id,
                Query {
                    latest: true,
                    ..Default::default()
                },
            )
            .await?
            .positions
            .first()
            .map(|row| TimelineEventId::from_seq(row.event_seq)))
    }

    pub(crate) async fn turn_notices(
        &self,
        identities: &[AgentTurnRef],
        through_event_seq: i64,
    ) -> TalosResult<Vec<TimelineEvent>> {
        #[cfg(test)]
        if self.sessions.is_none() {
            return {
                self.execution_store
                    .list_turn_notices(identities, through_event_seq)
                    .await
                    .map(|records| records.into_iter().map(map_timeline_record).collect())
            };
        }
        let Some(first) = identities.first() else {
            return Ok(Vec::new());
        };
        if identities
            .iter()
            .any(|id| id.session_id != first.session_id)
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(self
            .positions(
                &first.session_id,
                Query {
                    notices_only: true,
                    through: Some(through_event_seq),
                    turn_ids: identities.iter().map(|id| id.turn_id.clone()).collect(),
                    ..Default::default()
                },
            )
            .await?
            .into_iter()
            .filter_map(|row| row.notice.map(map_timeline_record))
            .collect())
    }

    pub(crate) async fn unadmitted_placement_notices(
        &self,
        session_id: &str,
        after_event_seq: i64,
        through_event_seq: i64,
        high_water: i64,
    ) -> TalosResult<Vec<TimelineEvent>> {
        #[cfg(test)]
        if self.sessions.is_none() {
            return {
                self.execution_store
                    .list_unadmitted_placement_notices(
                        session_id,
                        after_event_seq,
                        through_event_seq,
                        high_water,
                    )
                    .await
                    .map(|records| records.into_iter().map(map_timeline_record).collect())
            };
        }

        Ok(self
            .positions(
                session_id,
                Query {
                    notices_only: true,
                    unadmitted_only: true,
                    high_water: Some(high_water),
                    after: Some(after_event_seq),
                    through: Some(through_event_seq.min(high_water)),
                    ..Default::default()
                },
            )
            .await?
            .into_iter()
            .filter_map(|row| row.notice.map(map_timeline_record))
            .collect())
    }

    pub(crate) async fn get_event(
        &self,
        event_seq: i64,
    ) -> TalosResult<Option<talos_store::session::agent_execution::TimelinePosition>> {
        #[cfg(test)]
        if self.sessions.is_none() {
            return {
                Ok(self
                    .execution_store
                    .timeline_positions(None, event_seq, 1)
                    .await?
                    .pop())
            };
        }
        let (_, scope) = self.source.as_ref().ok_or_else(expired_cursor_error)?;
        Ok(self
            .positions(
                &scope.session_id,
                Query {
                    after: Some(event_seq.saturating_sub(1)),
                    through: Some(event_seq),
                    limit: Some(1),
                    ..Default::default()
                },
            )
            .await?
            .pop())
    }

    pub fn subscribe_live_events(&self) -> broadcast::Receiver<TimelineEvent> {
        self.live_tx.subscribe()
    }

    pub(crate) async fn publish_active_turn(&self, session_id: &str) -> TalosResult<()> {
        let _ = self
            .active_tx
            .send(self.active_turn_change(session_id).await?);
        Ok(())
    }

    pub(super) async fn active_turn_change(
        &self,
        session_id: &str,
    ) -> TalosResult<talos_agent_api::SessionActiveTurnChangedNotification> {
        let state = talos_agent_api::SessionActiveTurnStatus {
            active_turn: self.display_active_turn(session_id).await?,
            latest_event_id: self
                .latest_event_id(session_id)
                .await?
                .map(|id| id.to_string()),
        };
        Ok(talos_agent_api::SessionActiveTurnChangedNotification {
            session_id: session_id.into(),
            state,
        })
    }

    /// Commit a product notice before publishing it on the existing Session stream.
    pub(crate) async fn publish_notice(
        &self,
        notice: talos_agent_api::TimelineSystemNotice,
    ) -> TalosResult<TimelineEvent> {
        let key = match &notice.notice.content {
            talos_agent_api::SystemNoticeContent::GitPlacement(p) => Some(
                if matches!(p.status, talos_agent_api::GitPlacementStatus::Started) {
                    "placement-started"
                } else {
                    "placement-finished"
                }
                .into(),
            ),
            _ => None,
        };
        let (event, inserted) = self.append_notice(notice, key).await?;
        if inserted {
            let _ = self.live_tx.send(event.clone());
        }
        Ok(event)
    }

    pub(crate) async fn publish_settlement_warning(
        &self,
        fact: &talos_store::session::WorkerSettlementRecord,
        warning: talos_agent_api::AgentSystemNotice,
    ) -> TalosResult<bool> {
        if self.history_generation(&fact.identity.session_id).await? != Some(fact.cursor.generation)
        {
            return Err(expired_cursor_error());
        }
        let key = format!(
            "warning:{}:{}",
            fact.cursor.offset,
            serde_json::to_string(&warning).map_err(|_| expired_cursor_error())?
        );
        let (event, inserted) = self
            .append_notice(
                talos_agent_api::TimelineSystemNotice {
                    identity: fact.identity.clone(),
                    occurred_at: fact.occurred_at,
                    notice: warning,
                },
                Some(key),
            )
            .await?;
        if inserted {
            let _ = self.live_tx.send(event);
        }
        Ok(inserted)
    }

    /// Publish only the notice newly committed with this settlement receipt.
    pub(crate) async fn complete_worker_settlement_with_notice(
        &self,
        cursor: &agent_protocol::AgentSessionEventCursor,
        notice: talos_agent_api::TimelineSystemNotice,
    ) -> TalosResult<bool> {
        if notice.identity.session_id != cursor.session_id
            || self.history_generation(&cursor.session_id).await? != Some(cursor.generation)
        {
            return Err(expired_cursor_error());
        }
        let (event, inserted) = self
            .append_notice(notice, Some(format!("settled:{}", cursor.offset)))
            .await?;
        self.execution_store
            .complete_worker_settlement(cursor)
            .await?;
        if inserted {
            let _ = self.live_tx.send(event);
        }
        Ok(inserted)
    }

    pub(crate) async fn display_active_turn(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<talos_agent_api::TimelineActiveTurn>> {
        #[cfg(test)]
        if self.sessions.is_none() {
            return {
                Ok(self
                    .get_active_turn(session_id)
                    .await?
                    .map(super::mapping::map_timeline_active_turn))
            };
        }

        self.timeline(
            session_id,
            Query {
                active: true,
                ..Default::default()
            },
        )
        .await?
        .active_json
        .map(|raw| serde_json::from_str(&raw).map_err(|_| expired_cursor_error()))
        .transpose()
    }

    #[cfg(test)]
    pub(crate) async fn get_active_turn(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<AgentActiveTurnRecord>> {
        self.execution_store.get_agent_active_turn(session_id).await
    }

    pub(crate) async fn list_latest_terminal_events(
        &self,
        session_id: &str,
        before_event_seq: Option<i64>,
        limit: usize,
    ) -> TalosResult<Vec<talos_store::session::agent_execution::TimelinePosition>> {
        #[cfg(test)]
        if self.sessions.is_none() {
            return {
                self.execution_store
                    .list_latest_agent_terminal_events(
                        session_id,
                        before_event_seq,
                        limit.clamp(1, MAX_TIMELINE_READ_LIMIT),
                    )
                    .await
            };
        }

        let mut rows = self
            .positions(
                session_id,
                Query {
                    terminals_only: true,
                    descending: true,
                    through: before_event_seq.map(|v| v.saturating_sub(1)),
                    limit: Some(limit as u32),
                    ..Default::default()
                },
            )
            .await?;
        rows.reverse();
        Ok(rows)
    }

    pub(crate) async fn list_terminal_events_after(
        &self,
        session_id: &str,
        after_event_seq: i64,
        through_event_seq: Option<i64>,
        limit: usize,
    ) -> TalosResult<Vec<talos_store::session::agent_execution::TimelinePosition>> {
        #[cfg(test)]
        if self.sessions.is_none() {
            return {
                self.execution_store
                    .list_agent_terminal_events_after(
                        session_id,
                        after_event_seq,
                        through_event_seq,
                        limit.clamp(1, MAX_TIMELINE_READ_LIMIT),
                    )
                    .await
            };
        }

        self.positions(
            session_id,
            Query {
                terminals_only: true,
                after: Some(after_event_seq),
                through: through_event_seq,
                limit: Some(limit as u32),
                ..Default::default()
            },
        )
        .await
    }

    /// Publish records returned by one successful Store commit.
    pub(crate) fn publish_committed(
        &self,
        records: impl IntoIterator<Item = AgentEventRecord>,
    ) -> Vec<TimelineEvent> {
        records
            .into_iter()
            .map(|record| {
                let event = map_timeline_record(record);
                let _ = self.live_tx.send(event.clone());
                event
            })
            .collect()
    }
}

pub(super) fn expired_cursor_error() -> TalosError {
    TalosError::new(
        ErrorCode::EventCursorExpired,
        "timeline cursor is not available in canonical Agent history",
    )
}

#[cfg(test)]
#[path = "event_log_tests.rs"]
mod tests;
