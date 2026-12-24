//! Authorized execution snapshots and live timeline observation.
use crate::timeline::TimelineEventId;
use crate::timeline::TimelineSubscribeCommand;
use crate::TalosService;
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
        let (session, events) = self
            .prepare_timeline_observation(actor, &request.session_id)
            .await?;
        let after_event_id = parse_timeline_event_id(request.since_event_id)?;
        let command = TimelineSubscribeCommand {
            session_id: request.session_id,
            turn_id: request.turn_id.clone(),
            after_event_id,
            replay_limit: request.replay_limit.unwrap_or(1).max(1),
            close_when_idle: request.close_when_idle.unwrap_or(false),
            close_on_terminal: request.close_on_terminal.unwrap_or(false),
        };
        let subscription = if request.turn_id.is_none() && session.tree_root_session_id.is_none() {
            let automation = match self.turns.automation.get() {
                Some(route) if events.event_service().source.is_some() => {
                    Some(route.watch(session, self.turns.clone()).await)
                }
                _ => None,
            };
            events
                .subscribe_with_changes(
                    command,
                    self.turns.message_queue.subscribe_changed(),
                    automation,
                )
                .await?
        } else {
            events.subscribe(command).await?
        };
        Ok(subscription)
    }

    // Opening a page must not claim ownership, replay accounting or start automation.
    pub(crate) async fn history_reader(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<crate::timeline::TimelineSubscriptionService> {
        let session = self.access.load_history_session(actor, session_id).await?;
        self.sessions.ensure_execution_supported(session_id).await?;
        let scope = self.sessions.build_agent_session_context(&session).await?;
        Ok(self.events.for_session(scope))
    }

    async fn prepare_timeline_observation(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<(
        talos_store::session::SessionRecord,
        crate::timeline::TimelineSubscriptionService,
    )> {
        let session = self.access.load_history_session(actor, session_id).await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let session =
            if self.turns.automation.get().is_some() && session.tree_root_session_id.is_none() {
                self.sessions.resolve_settings(session).await?
            } else {
                session
            };
        let scope = self.prepare_execution_timeline_read(&session).await?;
        Ok((session, self.events.for_session(scope)))
    }

    async fn prepare_execution_timeline_read(
        &self,
        session: &talos_store::session::SessionRecord,
    ) -> ServiceResult<agent_protocol::AgentSessionContext> {
        let _refresh_lease = match self.turns.pin_session(&session.id) {
            Ok(lease) => lease,
            // Peers may read the authorized journal but must not drive delivery or automation.
            Err(error) if error.is_code(talos_error::ErrorCode::SessionHeld) => {
                return self.sessions.build_agent_session_context(session).await;
            }
            Err(error) => return Err(error),
        };
        let (scope, state) = self.turns.refresh_execution_state(session).await?;
        self.turns.select_automation_session(session).await;
        self.turns.select_session_for_scan(&session.id);
        if !self.turns.has_local_delivery(&session.id) {
            if state
                .as_ref()
                .is_some_and(|state| state.active_turn.is_some())
            {
                self.turns.observe_execution(session, u64::MAX);
            } else if state.is_some() {
                self.turns.settle_delivered(&session.id);
            }
        }
        Ok(scope)
    }

    pub async fn get_active_turn(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<talos_agent_api::SessionActiveTurnResponse> {
        let events = self.history_reader(actor, session_id).await?;
        events.event_service().read_active_turn(session_id).await
    }

    pub async fn recover_timeline(
        &self,
        actor: &Actor,
        request: RecoverTimelineRequest,
    ) -> ServiceResult<talos_agent_api::RecoverTimelineResponse> {
        let (_, events) = self
            .prepare_timeline_observation(actor, &request.session_id)
            .await?;
        let after_event_id = parse_timeline_event_id(request.after_event_id)?;
        events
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
