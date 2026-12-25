//! Resolve read-only Timeline positions on the authorized session's owning Computer.
use super::{events::expired_cursor_error, TimelineEventService};
use agent_protocol::{SessionTimeline, SessionTimelineRequest};
use talos_agent_api::{AgentTurnRef, TimelineEventPayload, TimelineSystemNotice};
use talos_error::{TalosError, TalosResult};
use talos_store::session::{agent_execution::TimelinePosition, TimelineEventRecord};

impl TimelineEventService {
    pub(crate) async fn timeline(
        &self,
        id: &str,
        mut request: SessionTimelineRequest,
    ) -> TalosResult<SessionTimeline> {
        if request.notice_json.is_some()
            || request.acknowledge_offset.is_some()
            || request.settled_offset.is_some()
        {
            return Err(TalosError::internal(
                "Timeline queries are strictly read-only.",
            ));
        }
        #[cfg(test)]
        if self.environment.is_none() && self.execution_store.is_none() {
            let store = self
                .test_session_store
                .as_ref()
                .ok_or_else(expired_cursor_error)?;
            let journal = store.test_journal().await;
            let generation = self.history_generation(id).await?.unwrap_or_default();
            talos_store::test_fixtures::seed_events(&journal.execution, id, generation, &[])
                .await?;
            let result = journal.timeline(id, generation, request.clone()).await?;
            self.probe.after_query(&request).await;
            return Ok(result);
        }
        let scope = self.history_source(id).await?;
        request.session_id = scope.session_id.clone();
        request.provider_kind = scope.provider_kind;
        request.bound_agent_id = scope.bound_agent_id.clone();
        if let Some(environment) = &self.environment {
            request.generation = environment
                .history_generation(scope.clone())
                .await?
                .unwrap_or_default();
            let context = agent_protocol::EnvironmentContext {
                user_id: scope.workspace.user_id,
                workspace_id: Some(scope.workspace.workspace_id),
                username: None,
            };
            return environment.session_timeline(context, request).await;
        }
        if let Some(store) = &self.execution_store {
            request.generation = store.history_generation(&scope).await?.unwrap_or_default();
            return store
                .session_timeline(&scope.workspace.user_id, request)
                .await;
        }
        Err(expired_cursor_error())
    }

    pub(crate) async fn positions(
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
