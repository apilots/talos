//! Report secondary product failures without changing canonical execution outcomes.

use talos_agent_api::{
    AgentSystemNotice, AgentTurnRef, SystemNoticeContent, TimelineEvent, TimelineEventPayload,
    TimelineSystemNotice,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::TurnService;

impl TurnService {
    pub(super) async fn timeline_scope(
        &self,
        session_id: &str,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        let binding = self
            .sessions
            .load_binding(session_id)
            .await?
            .ok_or_else(expired_notice_error)?;
        self.sessions.build_agent_session_context(&binding).await
    }

    pub(super) async fn write_timeline(
        &self,
        scope: &agent_protocol::AgentSessionContext,
        mut request: agent_protocol::SessionTimelineRequest,
    ) -> TalosResult<agent_protocol::SessionTimeline> {
        request.session_id = scope.session_id.clone();
        request.provider_kind = scope.provider_kind;
        request.bound_agent_id = scope.bound_agent_id.clone();
        if let Some(store) = &self.core.execution_store {
            if request.acknowledge_offset.is_none() && request.settled_offset.is_none() {
                request.generation = store.history_generation(scope).await?.unwrap_or_default();
            }
            return store
                .session_timeline(&scope.workspace.user_id, request)
                .await;
        }
        if let Some(environment) = &self.core.environment {
            if request.acknowledge_offset.is_none() && request.settled_offset.is_none() {
                request.generation = environment
                    .history_generation(scope.clone())
                    .await?
                    .unwrap_or_default();
            }
            let context = agent_protocol::EnvironmentContext {
                user_id: scope.workspace.user_id.clone(),
                workspace_id: Some(scope.workspace.workspace_id.clone()),
                username: None,
            };
            return environment.session_timeline(context, request).await;
        }
        Err(super::driver::execution_unavailable())
    }

    pub(super) async fn persist_notice(
        &self,
        notice: TimelineSystemNotice,
        key: Option<String>,
        broadcast: bool,
    ) -> TalosResult<(TimelineEvent, bool)> {
        let scope = self.timeline_scope(&notice.identity.session_id).await?;
        let request = agent_protocol::SessionTimelineRequest {
            notice_key: key,
            notice_json: Some(serde_json::to_string(&notice).map_err(|_| expired_notice_error())?),
            ..Default::default()
        };
        let mut reply = self.write_timeline(&scope, request).await?;
        let row = reply.positions.pop().ok_or_else(expired_notice_error)?;
        let stored: TimelineSystemNotice = serde_json::from_str(
            row.notice_json
                .as_deref()
                .ok_or_else(expired_notice_error)?,
        )
        .map_err(|_| expired_notice_error())?;
        if stored.identity != notice.identity {
            return Err(expired_notice_error());
        }
        let event = crate::timeline::mapping::map_timeline_record(
            talos_store::session::TimelineEventRecord {
                event_seq: row.event_seq,
                persisted_at: row.persisted_at,
                event: TimelineEventPayload::SystemNotice(stored),
            },
        );
        if broadcast && reply.inserted {
            self.delivery
                .event_service
                .broadcast_committed(event.clone());
        }
        Ok((event, reply.inserted))
    }

    /// Commit a product notice before broadcasting it on the existing Session stream.
    pub(super) async fn publish_notice(
        &self,
        notice: TimelineSystemNotice,
    ) -> TalosResult<TimelineEvent> {
        let key = match &notice.notice.content {
            SystemNoticeContent::GitPlacement(p) => Some(
                if matches!(p.status, talos_agent_api::GitPlacementStatus::Started) {
                    "placement-started"
                } else {
                    "placement-finished"
                }
                .into(),
            ),
            _ => None,
        };
        let (event, _) = self.persist_notice(notice, key, true).await?;
        Ok(event)
    }

    pub(super) async fn publish_placement_notice(
        &self,
        notice: TimelineSystemNotice,
    ) -> TalosResult<()> {
        self.publish_notice(notice).await?;
        Ok(())
    }

    pub(super) async fn report_settlement_warning(
        &self,
        fact: &crate::timeline::delivery::PendingEffect,
        error: TalosError,
    ) -> TalosResult<()> {
        if self
            .publish_settlement_warning(fact, error.to_api_error())
            .await?
        {
            talos_logging::report_error(&error);
        }
        Ok(())
    }

    pub(super) async fn publish_settlement_warning(
        &self,
        fact: &crate::timeline::delivery::PendingEffect,
        error: talos_error::ApiError,
    ) -> TalosResult<bool> {
        if self
            .delivery
            .event_service
            .history_generation(&fact.identity.session_id)
            .await?
            != Some(fact.cursor.generation)
        {
            return Err(expired_notice_error());
        }
        let notice = warning(error);
        let key = format!(
            "warning:{}:{}",
            fact.cursor.offset,
            serde_json::to_string(&notice).map_err(|_| expired_notice_error())?
        );
        let (_, inserted) = self
            .persist_notice(
                TimelineSystemNotice {
                    identity: fact.identity.clone(),
                    occurred_at: fact.occurred_at,
                    notice,
                },
                Some(key),
                true,
            )
            .await?;
        Ok(inserted)
    }

    /// Completion and delivery owners report once, then publish the safe notice.
    /// Persistence failure is a separate diagnostic; never fabricate a durable cursor.
    pub(super) async fn report_warning(&self, identity: &AgentTurnRef, error: TalosError) {
        talos_logging::report_error(&error);
        self.publish_warning(identity, error.to_api_error()).await;
    }

    /// Execution already reported its typed source; product only publishes its safe notice.
    pub(super) async fn publish_warning(
        &self,
        identity: &AgentTurnRef,
        error: talos_error::ApiError,
    ) {
        if let Err(persistence_error) = self
            .publish_notice(TimelineSystemNotice {
                identity: identity.clone(),
                occurred_at: chrono::Utc::now().timestamp(),
                notice: warning(error),
            })
            .await
        {
            talos_logging::report_error(&persistence_error.context("persist a product warning"));
        }
    }
}

pub(super) fn expired_notice_error() -> TalosError {
    TalosError::new(
        ErrorCode::EventCursorExpired,
        "timeline cursor is not available in canonical Agent history",
    )
}

fn warning(error: talos_error::ApiError) -> AgentSystemNotice {
    AgentSystemNotice {
        level: talos_types::TalosTimelineNoticeLevel::Warning,
        content: SystemNoticeContent::Error(error),
    }
}
