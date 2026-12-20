//! Resolve public positions only on the authorized session's owning Computer.
use super::{event_log::expired_cursor_error, TimelineEventService};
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
        let worker = sessions
            .coordinator
            .worker_environment(&binding.execution_node_id, &binding.user_id)
            .await?;
        request.session_id = binding.id;
        request.agent_id = binding.agent_id;
        request.generation = sessions.product_history_generation(id).await?;
        let context = agent_protocol::WorkerEnvironmentContext {
            user_id: scope.workspace.user_id,
            workspace_id: Some(binding.workspace_id),
            username: None,
        };
        let node = &binding.execution_node_id;
        while let Some((batch, imports)) = self
            .execution_store
            .pending_timeline_batch(id, node, request.generation)
            .await?
        {
            let receipt = worker
                .session_timeline(
                    context.clone(),
                    SessionTimelineRequest {
                        session_id: id.to_owned(),
                        agent_id: request.agent_id.clone(),
                        generation: request.generation,
                        imports,
                        ..Default::default()
                    },
                )
                .await?;
            if receipt.generation != request.generation || !receipt.inserted {
                return Err(expired_cursor_error());
            }
            self.execution_store
                .confirm_timeline_batch(id, node, request.generation, batch)
                .await?;
        }
        worker.session_timeline(context, request).await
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
        #[cfg(test)]
        if self.sessions.is_none() {
            let (record, inserted) = self
                .execution_store
                .append_timeline_notice(notice, key)
                .await?;
            return Ok((super::mapping::map_timeline_record(record), inserted));
        }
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
