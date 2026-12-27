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
        // Subscribe before the first asynchronous read. The authorized primary stream
        // filters both invalidations by Session and closes explicitly on lag.
        let queue_changes = self.turns.subscribe_queue_changes();
        let automation_changes = self
            .session_automation
            .as_ref()
            .filter(|_| self.product_automation.get().is_some())
            .map(|automation| automation.subscribe_changed());
        let (session, events) = self
            .history_reader_with_session(actor, &request.session_id)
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
            let automation = automation_changes.filter(|_| events.event_service().source.is_some());
            events
                .subscribe_with_changes(command, queue_changes, automation)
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
        let (_, events) = self.history_reader_with_session(actor, session_id).await?;
        Ok(events)
    }

    async fn history_reader_with_session(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<(
        talos_store::session::SessionBinding,
        crate::timeline::TimelineSubscriptionService,
    )> {
        let session = self.access.load_history_session(actor, session_id).await?;
        self.sessions.ensure_history_supported(&session).await?;
        let scope = self.sessions.build_agent_session_context(&session).await?;
        Ok((session, self.events.for_session(scope)))
    }

    pub async fn get_active_turn(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<talos_agent_api::SessionActiveTurnResponse> {
        let session = self
            .access
            .load_observation_binding(actor, session_id)
            .await?;
        if session.session_kind == talos_types::SessionKind::Work {
            self.sessions.ensure_execution_supported(session_id).await?;
        } else {
            self.sessions.ensure_history_supported(&session).await?;
        }
        let scope = self.sessions.build_agent_session_context(&session).await?;
        self.events
            .for_session(scope)
            .event_service()
            .read_active_turn(session_id)
            .await
    }

    pub async fn recover_timeline(
        &self,
        actor: &Actor,
        request: RecoverTimelineRequest,
    ) -> ServiceResult<talos_agent_api::RecoverTimelineResponse> {
        let events = self.history_reader(actor, &request.session_id).await?;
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
