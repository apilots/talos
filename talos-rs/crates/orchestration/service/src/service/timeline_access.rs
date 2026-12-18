//! Product Timeline reads and cursor materialization share the original Service.
use super::TalosService;
use crate::timeline::TimelineEventId;
use crate::timeline::TimelineSubscribeCommand;
use crate::{Actor, ServiceResult, TimelineSubscription};
use talos_types::{RecoverTimelineRequest, SubscribeTimelineRequest};

impl TalosService {
    pub async fn subscribe_timeline(
        &self,
        actor: &Actor,
        request: SubscribeTimelineRequest,
    ) -> ServiceResult<talos_types::SubscribeTimelineResponse> {
        let subscription = self.open_timeline_subscription(actor, request).await?;
        Ok(subscription.response())
    }

    pub async fn open_timeline_subscription(
        &self,
        actor: &Actor,
        request: SubscribeTimelineRequest,
    ) -> ServiceResult<TimelineSubscription> {
        let session = self
            .access
            .load_history_session(actor, &request.session_id)
            .await?;
        if self
            .sessions
            .supports_worker_execution(&request.session_id)
            .await?
        {
            self.prepare_worker_timeline_read(&session).await?;
        }
        let after_event_id = parse_timeline_event_id(request.since_event_id)?;
        let command = TimelineSubscribeCommand {
            session_id: request.session_id,
            turn_id: request.turn_id.clone(),
            after_event_id,
            replay_limit: request.replay_limit.unwrap_or(1).max(1),
            close_when_idle: request.close_when_idle.unwrap_or(false),
            close_on_terminal: request.close_on_terminal.unwrap_or(false),
        };
        let subscription = if request.turn_id.is_none()
            && matches!(
                session.tree_identity,
                talos_types::SessionTreeIdentity::Primary
            ) {
            let automation = self.turns.installed_automation();
            self.events
                .subscribe_with_changes(
                    command,
                    self.turns.message_queue.subscribe_changed(),
                    automation
                        .as_ref()
                        .map(|service| service.subscribe_changed()),
                    automation,
                )
                .await?
        } else {
            self.events.subscribe(command).await?
        };
        Ok(subscription)
    }

    pub(super) async fn prepare_worker_timeline_read(
        &self,
        session: &talos_store::session::SessionRecord,
    ) -> ServiceResult<()> {
        let personal = self.node_type == talos_types::NodeType::Personal
            && session.execution_node_id == "embedded";
        self.turns.select_session_for_scan(&session.id);
        let _refresh_lease = if let Some(owner) = self.turns.session_owner() {
            // Ordinary personal views read the shared projection directly.
            if personal
                && matches!(
                    session.tree_identity,
                    talos_types::SessionTreeIdentity::Primary
                )
                && self
                    .turns
                    .canonical_active_turn(&session.id)
                    .await?
                    .is_none()
            {
                return Ok(());
            }
            match owner.pin(&session.id) {
                Ok(lease) => Some(lease),
                Err(error) if error.is_code(talos_error::ErrorCode::SessionHeld) => return Ok(()),
                Err(error) => return Err(error),
            }
        } else {
            None
        };
        if self
            .sessions
            .execution_node_permanently_removed(session)
            .await?
        {
            return Ok(());
        }
        let state = match self.turns.refresh_worker_state(session).await {
            Ok(state) => state,
            Err(error)
                if error.is_code(talos_error::ErrorCode::ServiceUnavailable)
                    || error.is_code(talos_error::ErrorCode::Timeout) =>
            {
                talos_logging::report_error(&error);
                return Ok(());
            }
            Err(error) => return Err(error),
        };
        if let Some(active) = self.turns.canonical_active_turn(&session.id).await? {
            if state.as_ref().and_then(|s| s.active_turn.as_ref()) != Some(&active.identity)
                && !self.turns.is_turn_execution_active(&active.identity)
            {
                // The Worker and its projection may have advanced between reads.
                self.turns.observe_active_turn(session).await?;
            }
        }
        if personal
            || !matches!(
                session.tree_identity,
                talos_types::SessionTreeIdentity::Primary
            )
        {
            return Ok(());
        }
        if let Err(error) = self.reconcile_session_goal(&session.id).await {
            talos_logging::report_error(&error);
        }
        Ok(())
    }

    pub async fn recover_timeline(
        &self,
        actor: &Actor,
        request: RecoverTimelineRequest,
    ) -> ServiceResult<talos_agent_api::RecoverTimelineResponse> {
        let session = self
            .access
            .load_history_session(actor, &request.session_id)
            .await?;
        if self
            .sessions
            .supports_worker_execution(&request.session_id)
            .await?
        {
            self.prepare_worker_timeline_read(&session).await?;
        }
        let after_event_id = parse_timeline_event_id(request.after_event_id)?;
        self.events
            .recover_timeline(
                &request.session_id,
                after_event_id.as_ref(),
                request.replay_limit.unwrap_or(1).max(1),
            )
            .await
    }
}

fn parse_timeline_event_id(value: Option<String>) -> ServiceResult<Option<TimelineEventId>> {
    value
        .map(|raw| {
            let event_id = TimelineEventId::from(raw);
            event_id.event_seq()?;
            Ok(event_id)
        })
        .transpose()
}
