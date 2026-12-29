//! Running Turn reads paired with the exact durable event offset they cover.
use talos_agent_api::{
    ActiveTurnSnapshot, ActiveTurnState, SessionActiveTurnResponse, SystemNoticeContent,
    TimelineActiveTurn, TimelineEventPayload,
};
use talos_error::TalosResult;

use super::{TimelineEventId, TimelineEventService};

impl TimelineEventService {
    pub(crate) async fn read_active_turn(
        &self,
        session_id: &str,
    ) -> TalosResult<SessionActiveTurnResponse> {
        for _ in 0..3 {
            let generation = self.history_generation(session_id).await?;
            let response = self.read_active_turn_snapshot(session_id).await;
            if generation == self.history_generation(session_id).await? {
                return response.map(|mut snapshot| {
                    snapshot.history_generation = Some(generation.unwrap_or_default());
                    snapshot
                });
            }
        }
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::Conflict,
            "Session history changed repeatedly while reading the active Turn.",
        ))
    }

    async fn read_active_turn_snapshot(
        &self,
        session_id: &str,
    ) -> TalosResult<SessionActiveTurnResponse> {
        // Capture the record first: execution can advance while reduction runs,
        // but content must never claim an offset newer than the captured record.
        let active = self.display_active_turn(session_id).await?;
        let latest = self.latest_event_id(session_id).await?;
        let through = active
            .as_ref()
            .map(|turn| TimelineEventId::from(turn.last_event_id.clone()).event_seq())
            .or_else(|| latest.as_ref().map(TimelineEventId::event_seq))
            .transpose()?
            .unwrap_or_default();
        let last_completed_event_seq = self
            .list_latest_terminal_events(session_id, Some(through.saturating_add(1)), 1)
            .await?
            .last()
            .map_or(0, |event| event.event_seq);
        let latest_event_id = latest.map(|id| id.to_string());
        let Some(active_turn) = active else {
            return Ok(SessionActiveTurnResponse {
                history_generation: None,
                active_turn: None,
                last_completed_event_seq,
                latest_event_id,
            });
        };
        Ok(SessionActiveTurnResponse {
            history_generation: None,
            active_turn: Some(
                self.read_turn_snapshot(active_turn, last_completed_event_seq)
                    .await?,
            ),
            last_completed_event_seq,
            latest_event_id,
        })
    }

    async fn read_turn_snapshot(
        &self,
        active_turn: TimelineActiveTurn,
        last_completed_event_seq: i64,
    ) -> TalosResult<ActiveTurnSnapshot> {
        let through = TimelineEventId::from(active_turn.last_event_id.clone()).event_seq()?;
        let scope = self
            .history_source(&active_turn.identity.session_id)
            .await?;
        // The owner can answer the exact pending action without reading the
        // private brief, checkpoint, or tool events.
        if scope.session_kind == talos_types::SessionKind::Work {
            let pending_input = if active_turn.state == ActiveTurnState::WaitingForInput {
                self.active_waiting_input(&scope, &active_turn.identity)
                    .await?
            } else {
                None
            };
            return Ok(ActiveTurnSnapshot {
                pending_steering: None,
                active_turn,
                last_sequence: 0,
                last_event_seq: through,
                messages: vec![],
                metrics: Default::default(),
                pending_input,
                notices: vec![],
            });
        }
        let (last_sequence, messages, metrics, pending_input) =
            if scope.session_kind == talos_types::SessionKind::Primary {
                // Never reduce raw execution events into a public Primary active snapshot.
                let messages = self
                    .turn_visible_messages(
                        &scope,
                        std::slice::from_ref(&active_turn.identity.turn_id),
                        through,
                    )
                    .await?
                    .remove(&active_turn.identity.turn_id)
                    .unwrap_or_default();
                let pending_input = if active_turn.state == ActiveTurnState::WaitingForInput {
                    self.active_waiting_input(&scope, &active_turn.identity)
                        .await?
                } else {
                    None
                };
                (
                    0,
                    messages,
                    talos_agent_api::AgentRunMetrics::default(),
                    pending_input,
                )
            } else {
                let (checkpoint, mut pending_input) = self
                    .turn_checkpoint_with_pending(&active_turn.identity, through)
                    .await?;
                if active_turn.state == ActiveTurnState::Cancelling {
                    pending_input = None;
                }
                (
                    checkpoint.last_sequence,
                    checkpoint.messages,
                    checkpoint.metrics,
                    pending_input,
                )
            };
        let notices = if through > 0 {
            let mut notices = self
                .turn_notices(std::slice::from_ref(&active_turn.identity), through)
                .await?;
            // These placement notices precede the resumable cursor but have no
            // admitted Turn of their own, so the completed page cannot carry them.
            let preceding = self
                .unadmitted_placement_notices(
                    &active_turn.identity.session_id,
                    last_completed_event_seq,
                    through,
                    through,
                )
                .await?;
            notices.extend(preceding.into_iter().filter(|event| {
                matches!(&event.event, TimelineEventPayload::SystemNotice(notice)
                    if matches!(notice.notice.content, SystemNoticeContent::GitPlacement(_)))
            }));
            notices.sort_by_key(|notice| notice.event_seq);
            notices
        } else {
            Vec::new()
        };
        let pending_steering = if scope.session_kind == talos_types::SessionKind::Standard
            && scope.provider_kind == talos_types::AgentProviderKind::Kernel
        {
            Some(
                self.journal()
                    .await?
                    .pending_steering(
                        &scope,
                        std::slice::from_ref(&active_turn.identity.turn_id),
                        through,
                    )
                    .await?,
            )
        } else {
            None
        };
        Ok(ActiveTurnSnapshot {
            pending_steering,
            active_turn,
            last_sequence,
            last_event_seq: through,
            messages,
            metrics,
            pending_input,
            notices,
        })
    }
}

#[cfg(test)]
#[path = "snapshot_tests.rs"]
mod tests;
