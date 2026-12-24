//! Resolve public positions only on the authorized session's owning Computer.
use super::{event_log::expired_cursor_error, TimelineEventService};
use agent_protocol::{SessionTimeline, SessionTimelineRequest};
use std::sync::Arc;
use talos_agent_api::{AgentTurnRef, TimelineEventPayload, TimelineSystemNotice};
use talos_error::{TalosError, TalosResult};
use talos_store::session::{agent_execution::TimelinePosition, TimelineEventRecord};

impl TimelineEventService {
    pub(super) async fn local_timeline_target(
        &self,
        id: &str,
    ) -> TalosResult<(
        Arc<dyn agent_protocol::NodeEnvironment>,
        talos_store::session::SessionRecord,
        agent_protocol::AgentSessionContext,
    )> {
        let sessions = self.sessions.as_ref().ok_or_else(expired_cursor_error)?;
        let binding = sessions
            .load_binding(id)
            .await?
            .ok_or_else(expired_cursor_error)?;
        let scope = sessions.build_agent_session_context(&binding).await?;
        if self
            .source
            .as_ref()
            .is_some_and(|(_, expected)| expected != &scope)
        {
            return Err(TalosError::authorization_denied());
        }
        let environment = sessions
            .coordinator
            .local_environment(talos_types::LOCAL_COMPUTER_ID, &binding.user_id)
            .await?;
        Ok((environment, binding, scope))
    }

    pub(crate) async fn timeline(
        &self,
        id: &str,
        mut request: SessionTimelineRequest,
    ) -> TalosResult<SessionTimeline> {
        #[cfg(test)]
        if self.sessions.is_none() {
            let journal = self.execution_store.test_journal().await;
            let generation = self.history_generation(id).await?.unwrap_or_default();
            talos_store::test_fixtures::seed_events(&journal.execution, id, generation, &[])
                .await?;
            let result = journal.timeline(id, generation, request.clone()).await?;
            self.probe.after_query(&request).await;
            return Ok(result);
        }
        let (environment, binding, scope) = self.local_timeline_target(id).await?;
        request.session_id = binding.id;
        request.provider_kind = binding.provider_kind;
        request.bound_agent_id = binding.bound_agent_id;
        if request.acknowledge_offset.is_none() && request.settled_offset.is_none() {
            request.generation = environment
                .read_session_execution_state(scope.clone())
                .await?
                .map_or(0, |state| state.history_cursor.history_generation);
        }
        let context = agent_protocol::EnvironmentContext {
            user_id: scope.workspace.user_id,
            workspace_id: Some(binding.workspace_id),
            username: None,
        };
        environment.session_timeline(context, request).await
    }

    pub(super) async fn positions(
        &self,
        id: &str,
        request: SessionTimelineRequest,
    ) -> TalosResult<Vec<TimelinePosition>> {
        self.timeline(id, request)
            .await?
            .positions
            .into_iter()
            .map(|row| {
                let identity = AgentTurnRef::new(id, &row.turn_id);
                let notice = row
                    .notice_json
                    .map(|body| {
                        let notice: TimelineSystemNotice =
                            serde_json::from_str(&body).map_err(|_| expired_cursor_error())?;
                        if notice.identity != identity {
                            return Err(expired_cursor_error());
                        }
                        Ok(TimelineEventRecord {
                            event_seq: row.event_seq,
                            persisted_at: row.persisted_at,
                            event: TimelineEventPayload::SystemNotice(notice),
                        })
                    })
                    .transpose()?;
                Ok(TimelinePosition {
                    identity,
                    sequence: row.sequence,
                    terminal: row.terminal,
                    notice,
                    event_seq: row.event_seq,
                    persisted_at: row.persisted_at,
                })
            })
            .collect()
    }
}

impl TimelineEventService {
    pub(super) async fn append_notice(
        &self,
        notice: TimelineSystemNotice,
        key: Option<String>,
    ) -> TalosResult<(talos_agent_api::TimelineEvent, bool)> {
        let request = SessionTimelineRequest {
            notice_key: key,
            notice_json: Some(serde_json::to_string(&notice).map_err(|_| expired_cursor_error())?),
            ..Default::default()
        };
        let mut reply = self.timeline(&notice.identity.session_id, request).await?;
        let row = reply.positions.pop().ok_or_else(expired_cursor_error)?;
        let stored: TimelineSystemNotice = serde_json::from_str(
            row.notice_json
                .as_deref()
                .ok_or_else(expired_cursor_error)?,
        )
        .map_err(|_| expired_cursor_error())?;
        if stored.identity != notice.identity {
            return Err(expired_cursor_error());
        }
        let event = super::mapping::map_timeline_record(TimelineEventRecord {
            event_seq: row.event_seq,
            persisted_at: row.persisted_at,
            event: TimelineEventPayload::SystemNotice(stored),
        });
        Ok((event, reply.inserted))
    }
}
