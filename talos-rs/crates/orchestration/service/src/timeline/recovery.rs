use super::subscription::TimelineSubscriptionService;
use super::TimelineEventId;
use talos_agent_api::{RecoverTimelineResponse, TimelineCursorStatus, TimelineReplay};
use talos_error::TalosResult;

impl super::TimelineEventService {
    /// Keep public event IDs and notices. Replay canonical bodies from the bound Worker.
    pub(super) async fn read_replay_bodies(
        &self,
        source: (
            &dyn talos_coordinator::AgentCoordinator,
            &agent_protocol::AgentSessionContext,
        ),
        rows: Vec<talos_store::session::agent_execution::TimelinePosition>,
    ) -> TalosResult<Vec<talos_agent_api::TimelineEvent>> {
        use super::mapping::map_timeline_record;
        let mut events = Vec::with_capacity(rows.len());
        let mut rows = rows.into_iter().peekable();
        let mut advance = |events: &mut Vec<_>| {
            while let Some(row) = rows.next_if(|row| row.notice.is_some()) {
                if let Some(notice) = row.notice {
                    events.push(map_timeline_record(notice));
                }
            }
            rows.next()
        };
        let mut next = advance(&mut events);
        if let Some(first) = next.as_ref() {
            let identity = first.identity.clone();
            let sequence = first
                .sequence
                .ok_or_else(super::event_log::expired_cursor_error)?;
            let complete = self
                .scan_history(source, &identity, sequence, |fact| {
                    let row = next
                        .take()
                        .ok_or_else(super::event_log::expired_cursor_error)?;
                    if row.identity != fact.event.identity
                        || row.sequence != Some(fact.event.sequence)
                    {
                        return Err(super::event_log::expired_cursor_error());
                    }
                    events.push(map_timeline_record(
                        talos_store::session::AgentEventRecord {
                            event_seq: row.event_seq,
                            persisted_at: row.persisted_at,
                            event: fact.event,
                        },
                    ));
                    next = advance(&mut events);
                    Ok(next.is_none())
                })
                .await?;
            if !complete {
                return Err(super::event_log::expired_cursor_error());
            }
        }
        Ok(events)
    }
}

impl TimelineSubscriptionService {
    pub async fn replay_after(
        &self,
        session_id: &str,
        after_event_id: Option<&TimelineEventId>,
        limit: usize,
    ) -> TalosResult<TimelineReplay> {
        let high_water_mark_event_id = self.latest_event_id(session_id).await?;
        self.replay_after_through(
            session_id,
            after_event_id,
            limit,
            high_water_mark_event_id.as_ref(),
        )
        .await
    }

    pub(super) async fn replay_after_through(
        &self,
        session_id: &str,
        after_event_id: Option<&TimelineEventId>,
        limit: usize,
        high_water_mark_event_id: Option<&TimelineEventId>,
    ) -> TalosResult<TimelineReplay> {
        let high_water_mark_event_seq = match high_water_mark_event_id {
            Some(event_id) => Some(event_id.event_seq()?),
            None => None,
        };
        let mut events = self
            .event_service()
            .list_events_after(session_id, after_event_id, limit.max(1))
            .await?;
        if let Some(high_water_mark_event_seq) = high_water_mark_event_seq {
            events.retain(|event| event.event_seq <= high_water_mark_event_seq);
        } else {
            events.clear();
        }
        let last_replay_seq = events
            .last()
            .map(|event| event.event_seq)
            .unwrap_or_else(|| {
                after_event_id
                    .and_then(|event_id| event_id.event_seq().ok())
                    .unwrap_or_default()
            });
        let next_cursor = events
            .last()
            .filter(|event| {
                high_water_mark_event_seq.is_some_and(|high_water| event.event_seq < high_water)
            })
            .map(|event| event.event_id.clone());
        Ok(TimelineReplay {
            events,
            high_water_mark_event_id: high_water_mark_event_id.map(ToString::to_string),
            next_cursor,
            last_event_seq: last_replay_seq,
            cursor_status: if after_event_id.is_some() {
                TimelineCursorStatus::Current
            } else {
                TimelineCursorStatus::FromBeginning
            },
        })
    }

    pub async fn recover_timeline(
        &self,
        session_id: &str,
        after_event_id: Option<&TimelineEventId>,
        limit: usize,
    ) -> TalosResult<RecoverTimelineResponse> {
        let replay = self.replay_after(session_id, after_event_id, limit).await?;
        let active_turn = self.event_service().display_active_turn(session_id).await?;
        Ok(RecoverTimelineResponse {
            replay,
            active_turn,
        })
    }
}

#[cfg(feature = "control-plane")]
impl super::TimelineEventService {
    /// Resolve the canonical first user message even on a resumed stream.
    pub(super) async fn retry_wake_token(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
    ) -> TalosResult<Option<String>> {
        use talos_agent_api::{AgentEventPayload, AgentMessageRole};
        let Some(sessions) = &self.sessions else {
            return Ok(None);
        };
        let Some(nodes) = sessions
            .managed_nodes
            .as_ref()
            .filter(|n| n.managed_worker_enabled())
        else {
            return Ok(None);
        };
        let id = &identity.session_id;
        let Some(record) = sessions.load_binding(id).await? else {
            return Ok(None);
        };
        let node = &record.execution_node_id;
        if !nodes.is_managed_worker_node(node).await? {
            return Ok(None);
        }
        let server = nodes.server()?;
        let nonce = server.begin_retry_wake_grant(node, id);
        let (coordinator, scope) = self.history_source(id).await?;
        let mut source = None;
        let mut failure = None;
        self.scan_history((coordinator.as_ref(), &scope), identity, 1, |fact| {
            if &fact.event.identity != identity {
                return Ok(true);
            }
            match fact.event.payload {
                AgentEventPayload::MessageCompleted(message)
                    if source.is_none() && message.role == AgentMessageRole::User =>
                {
                    source = Some(message.message_id);
                }
                AgentEventPayload::TurnFailed(_) => {
                    failure = Some((fact.cursor, fact.event.sequence))
                }
                _ => {}
            }
            Ok(failure.is_some())
        })
        .await?;
        let (Some((cursor, sequence)), Some(message)) = (failure, source) else {
            return Ok(None);
        };
        // The Worker must still identify this failed Turn as its latest idle
        // completed history boundary. Replaying an older failure grants no Wake.
        let Some(state) = coordinator.read_session_execution_state(scope).await? else {
            return Ok(None);
        };
        if state.active_turn.is_some()
            || state.history_cursor.history_generation != cursor.generation
            || state.history_cursor.completed_turn_id.as_deref() != Some(identity.turn_id.as_str())
            || state.history_cursor.completed_event_sequence != sequence
        {
            return Ok(None);
        }
        server.retry_wake_token(node, id, &message, &nonce).await
    }
}
