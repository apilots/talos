use std::{ops::ControlFlow, sync::Arc, time::Duration};

use crate::TimelineEventService;
use talos_agent_api::{SystemNoticeContent, TimelineEvent, TimelineEventPayload, TimelineReplay};
use talos_error::{ApiError, ErrorCode, TalosResult};
use talos_types::{AutomationChangedNotification, MessageQueueChangedNotification};
use tokio::sync::{broadcast, mpsc};

use super::types::{
    TimelineEventStream, TimelineSubscribeCommand, TimelineSubscription,
    TimelineSubscriptionCloseReason, TimelineSubscriptionClosed, TimelineSubscriptionMessage,
};
use super::TimelineEventId;

#[derive(Clone)]
pub struct TimelineSubscriptionService {
    inner: Arc<TimelineEventService>,
    shared_home: bool,
}

impl TimelineSubscriptionService {
    pub fn new(inner: Arc<TimelineEventService>) -> Self {
        Self {
            inner,
            shared_home: false,
        }
    }

    pub(crate) fn for_session(&self, scope: agent_protocol::AgentSessionContext) -> Self {
        Self {
            inner: Arc::new(self.inner.with_source(scope)),
            shared_home: self.shared_home,
        }
    }

    pub(crate) fn set_shared_home(&mut self, shared_home: bool) {
        self.shared_home = shared_home;
    }

    pub async fn subscribe(
        &self,
        params: TimelineSubscribeCommand,
    ) -> TalosResult<TimelineSubscription> {
        self.subscribe_inner(params, None, None).await
    }

    /// Merge metadata invalidations into the existing authorized Session stream.
    /// Changes do not advance the canonical replay cursor or execute any work.
    pub async fn subscribe_with_changes(
        &self,
        params: TimelineSubscribeCommand,
        queue_changes: broadcast::Receiver<MessageQueueChangedNotification>,
        automation_changes: Option<broadcast::Receiver<AutomationChangedNotification>>,
    ) -> TalosResult<TimelineSubscription> {
        self.subscribe_inner(params, Some(queue_changes), automation_changes)
            .await
    }

    async fn subscribe_inner(
        &self,
        params: TimelineSubscribeCommand,
        queue_changes: Option<broadcast::Receiver<MessageQueueChangedNotification>>,
        automation_changes: Option<broadcast::Receiver<AutomationChangedNotification>>,
    ) -> TalosResult<TimelineSubscription> {
        let shared = match &self.inner.execution_store {
            Some(store) if self.shared_home && automation_changes.is_some() => Some(
                SharedAutomationChanges::new(
                    store.clone(),
                    &params.session_id,
                    self.inner.stopped.clone(),
                )
                .await?,
            ),
            _ => None,
        };
        let live_events = self.subscribe_live_events();
        let active_changes = self.inner.active_tx.subscribe();
        // An idle snapshot must precede the replay cut so it cannot hide a terminal fact.
        let has_live_turn = self
            .inner
            .display_active_turn(&params.session_id)
            .await?
            .is_some_and(|active| {
                params
                    .turn_id
                    .as_deref()
                    .is_none_or(|turn| turn == active.identity.turn_id)
            });
        // Subscribe before checking settlement and take the replay cut afterwards:
        // an outcome racing this read must land in either replay or live delivery.
        let has_live_turn = has_live_turn
            || (params.close_when_idle
                && params.close_on_terminal
                && self.pending_primary_outcome(&params).await?);
        let high_water_mark_event_id = self.latest_event_id(&params.session_id).await?;
        let last_consumed_seq = params
            .after_event_id
            .as_ref()
            .map(TimelineEventId::event_seq)
            .transpose()?
            .unwrap_or_default();
        let mut replay = self
            .replay_after_through(
                &params.session_id,
                params.after_event_id.as_ref(),
                params.replay_limit,
                high_water_mark_event_id.as_ref(),
            )
            .await?;
        if let Some(turn_id) = params.turn_id.as_deref() {
            replay
                .events
                .retain(|record| record.event.identity().turn_id == turn_id);
        }
        let events = spawn_subscription_stream(SubscriptionStreamParams {
            subscriptions: self.clone(),
            command: params.clone(),
            replay: replay.clone(),
            last_consumed_seq,
            live_events,
            active_changes,
            has_live_turn,
            queue_changes,
            automation_changes,
            shared,
        });
        Ok(TimelineSubscription {
            subscription_id: format!("sub_{}", uuid::Uuid::new_v4().simple()),
            session_id: params.session_id,
            high_water_mark_event_id,
            replay,
            events,
            has_live_turn,
        })
    }

    pub fn subscribe_live_events(&self) -> TimelineEventStream {
        self.inner.subscribe_live_events()
    }

    pub async fn latest_event_id(&self, session_id: &str) -> TalosResult<Option<TimelineEventId>> {
        self.inner.latest_event_id(session_id).await
    }

    pub async fn has_live_turn(&self, session_id: &str) -> TalosResult<bool> {
        Ok(self.inner.display_active_turn(session_id).await?.is_some())
    }

    async fn pending_primary_outcome(
        &self,
        command: &TimelineSubscribeCommand,
    ) -> TalosResult<bool> {
        if !self
            .inner
            .source
            .as_ref()
            .is_some_and(|scope| scope.session_kind == talos_types::SessionKind::Primary)
        {
            return Ok(false);
        }
        let (store, scope, generation) = self.inner.timeline_scope(&command.session_id).await?;
        crate::service::while_running(
            &self.inner.stopped,
            store.primary_outcome_pending(&scope, generation, command.turn_id.as_deref()),
        )
        .await
    }

    async fn blocked_observation(
        &self,
        command: &TimelineSubscribeCommand,
        through: i64,
    ) -> TalosResult<Option<ApiError>> {
        let Some(turn) = command
            .turn_id
            .as_deref()
            .filter(|_| command.close_on_terminal && through > 0)
        else {
            return Ok(None);
        };
        let Some(active) = self
            .inner
            .display_active_turn(&command.session_id)
            .await?
            .filter(|active| {
                active.identity.turn_id == turn
                    && TimelineEventId::from(active.last_event_id.clone())
                        .event_seq()
                        .is_ok_and(|seq| seq <= through)
            })
        else {
            return Ok(None);
        };
        let last_event_seq = TimelineEventId::from(active.last_event_id.clone()).event_seq()?;
        Ok(self
            .inner
            .turn_notices(std::slice::from_ref(&active.identity), through)
            .await?
            .into_iter()
            .rev()
            .filter(|record| record.event_seq >= last_event_seq)
            .find_map(|record| cleanup_error(&record.event).cloned()))
    }

    pub(crate) fn event_service(&self) -> &Arc<TimelineEventService> {
        &self.inner
    }
}

/// A shared home has one local broadcast per process and one durable token per Session.
struct SharedAutomationChanges {
    stopped: tokio_util::sync::CancellationToken,
    store: Arc<talos_store::SqliteExecutionStore>,
    session_id: String,
    token: Option<Vec<u8>>,
    notified: bool,
}

impl SharedAutomationChanges {
    async fn new(
        store: Arc<talos_store::SqliteExecutionStore>,
        session_id: &str,
        stopped: tokio_util::sync::CancellationToken,
    ) -> TalosResult<Self> {
        Ok(Self {
            token: crate::service::while_running(
                &stopped,
                store.automation_change_token(session_id),
            )
            .await?,
            stopped,
            store,
            session_id: session_id.into(),
            notified: false,
        })
    }

    async fn observe(&mut self, local: bool) -> TalosResult<bool> {
        let token = crate::service::while_running(
            &self.stopped,
            self.store.automation_change_token(&self.session_id),
        )
        .await?;
        // A local event may have been buffered before the initial token read.
        if token == self.token && (!local || self.notified) {
            return Ok(false);
        }
        self.token = token;
        self.notified = true;
        Ok(true)
    }
}

struct SubscriptionStreamParams {
    subscriptions: TimelineSubscriptionService,
    command: TimelineSubscribeCommand,
    replay: TimelineReplay,
    last_consumed_seq: i64,
    live_events: TimelineEventStream,
    active_changes: broadcast::Receiver<talos_agent_api::SessionActiveTurnChangedNotification>,
    has_live_turn: bool,
    queue_changes: Option<broadcast::Receiver<MessageQueueChangedNotification>>,
    automation_changes: Option<broadcast::Receiver<AutomationChangedNotification>>,
    shared: Option<SharedAutomationChanges>,
}

fn spawn_subscription_stream(
    params: SubscriptionStreamParams,
) -> mpsc::Receiver<TimelineSubscriptionMessage> {
    let (tx, rx) = mpsc::channel(256);
    let stopped = params.subscriptions.inner.stopped.clone();
    let shutdown_tx = tx.clone();
    let stream = async move {
        let SubscriptionStreamParams {
            subscriptions,
            command,
            replay,
            last_consumed_seq,
            mut live_events,
            mut active_changes,
            has_live_turn,
            mut queue_changes,
            mut automation_changes,
            mut shared,
        } = params;
        let mut last_sent_seq = last_consumed_seq;
        let session_id = command.session_id.as_str();
        if send_replay(
            &subscriptions,
            &command,
            &tx,
            Ok(replay),
            &mut last_sent_seq,
        )
        .await
        .is_break()
        {
            return;
        }

        if check_observation(&subscriptions, &command, &tx, last_sent_seq)
            .await
            .is_break()
        {
            return;
        }

        if command.close_when_idle && !has_live_turn {
            send_subscription_closed(
                &tx,
                TimelineSubscriptionCloseReason::Completed,
                "event subscription completed",
                None,
            )
            .await;
            return;
        }

        // Personal app-servers commit to the same Timeline but broadcast within one process.
        // Read ahead of this subscriber's cursor even if the local broadcaster is silent.
        let mut peer_commits = tokio::time::interval(Duration::from_secs(1));
        peer_commits.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        peer_commits.reset();
        loop {
            tokio::select! {
            _ = tx.closed() => return,
            _ = peer_commits.tick(), if subscriptions.shared_home => {
                const PAGE: usize = 128;
                let records = match subscriptions.inner.committed_events_after(session_id, last_sent_seq, PAGE).await {
                    Ok(records) => records,
                    Err(error) => {
                        talos_logging::report_error(&error);
                        send_subscription_closed(&tx, TimelineSubscriptionCloseReason::ServerShutdown, "event subscription replay failed", None).await;
                        return;
                    }
                };
                if shared.is_some() && forward_automation(&tx, &mut shared, session_id, false).await.is_break() {
                    return;
                }
                if records.is_empty() { continue; }
                if records.len() == PAGE {
                    peer_commits.reset_immediately();
                }
                for record in records {
                    if send_record(&subscriptions, &tx, record, &command, &mut last_sent_seq).await.is_break() { return; }
                }
                match subscriptions.inner.active_turn_change(session_id).await {
                    Ok(change) => {
                        if tx.send(TimelineSubscriptionMessage::ActiveTurnChanged(Box::new(change))).await.is_err() { return; }
                    }
                    Err(error) => {
                        close_after_read_error(&tx, &subscriptions.inner.stopped, &error, "active Turn display requires recovery").await;
                        return;
                    }
                }
            },
            change = active_changes.recv() => {
                match change {
                    Ok(change) if change.session_id == session_id => {
                        if tx.send(TimelineSubscriptionMessage::ActiveTurnChanged(Box::new(change))).await.is_err() { return; }
                    }
                    Ok(_) => {}
                    Err(_) => {
                        send_subscription_closed(&tx, TimelineSubscriptionCloseReason::Lagged, "active Turn display requires recovery", None).await;
                        return;
                    }
                }
            },
            timeline_event = live_events.recv() => match timeline_event {
                Ok(record) => {
                    if record.event.identity().session_id != session_id || record.event_seq <= last_sent_seq {
                        continue;
                    }
                    if record.event_seq == last_sent_seq + 1 {
                        if send_record(&subscriptions, &tx, record, &command, &mut last_sent_seq).await.is_break() { return; }
                        continue;
                    }
                    // Independent product writers may publish out of order; the durable log owns order.
                    let through = TimelineEventId::from(record.event_id);
                    let after = (last_sent_seq > 0).then(|| TimelineEventId::from_seq(last_sent_seq));
                    let page = subscriptions.replay_after_through(session_id, after.as_ref(), command.replay_limit, Some(&through)).await;
                    if send_replay(&subscriptions, &command, &tx, page, &mut last_sent_seq).await.is_break() { return; }
                }
                Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                    tracing::warn!(
                        skipped,
                        "timeline subscription lagged; closing stream for explicit recovery"
                    );
                    send_subscription_closed(
                        &tx,
                        TimelineSubscriptionCloseReason::Lagged,
                        "subscription lagged behind retained live events", None).await;
                    return;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    send_subscription_closed(
                        &tx,
                        TimelineSubscriptionCloseReason::ServerShutdown,
                        "event source closed", None).await;
                    return;
                }
            },
            automation_change = recv_change(&mut automation_changes), if automation_changes.is_some() => {
                match automation_change {
                    Ok(change) if change.session_id == session_id => {
                        if forward_automation(&tx, &mut shared, session_id, true).await.is_break() { return; }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        send_subscription_closed(&tx, TimelineSubscriptionCloseReason::Lagged, "automation metadata requires refresh", None).await;
                        return;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        send_subscription_closed(&tx, TimelineSubscriptionCloseReason::ServerShutdown, "automation metadata source closed", None).await;
                        return;
                    }
                }
            },
            queue_change = recv_change(&mut queue_changes), if queue_changes.is_some() => {
                match queue_change {
                    Ok(change) => {
                        if change.session_id != session_id {
                            continue;
                        }
                        if tx
                            .send(TimelineSubscriptionMessage::MessageQueueChanged(change))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Lagged(skipped)) => {
                        tracing::warn!(
                            skipped,
                            "message queue subscription lagged; closing stream for explicit refresh"
                        );
                        send_subscription_closed(
                            &tx,
                            TimelineSubscriptionCloseReason::Lagged,
                            "subscription lagged behind message queue changes", None).await;
                        return;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        send_subscription_closed(
                            &tx,
                            TimelineSubscriptionCloseReason::ServerShutdown,
                            "message queue event source closed", None).await;
                        return;
                    }
                }
            }
            }
        }
    };
    tokio::spawn(async move {
        // Prioritize shutdown across replay and in-flight reads without biasing live sources.
        tokio::select! {
            biased;
            _ = stopped.cancelled() => close_for_shutdown(&shutdown_tx).await,
            _ = stream => {}
        }
    });
    rx
}

async fn close_for_shutdown(tx: &mpsc::Sender<TimelineSubscriptionMessage>) {
    send_subscription_closed(
        tx,
        TimelineSubscriptionCloseReason::ServerShutdown,
        "execution host stopped",
        None,
    )
    .await;
}

async fn close_after_read_error(
    tx: &mpsc::Sender<TimelineSubscriptionMessage>,
    stopped: &tokio_util::sync::CancellationToken,
    error: &talos_error::TalosError,
    message: &str,
) {
    // A read can notice cancellation during the same poll as the outer select.
    if stopped.is_cancelled() {
        close_for_shutdown(tx).await;
    } else {
        talos_logging::report_error(error);
        send_subscription_closed(tx, TimelineSubscriptionCloseReason::Lagged, message, None).await;
    }
}

/// Drain the initial backlog and later publication gaps against their original replay cut.
/// The page cursor advances even when no event matches the subscribed Turn.
async fn send_replay(
    subscriptions: &TimelineSubscriptionService,
    command: &TimelineSubscribeCommand,
    tx: &mpsc::Sender<TimelineSubscriptionMessage>,
    mut page: TalosResult<TimelineReplay>,
    last_sent_seq: &mut i64,
) -> ControlFlow<()> {
    loop {
        let replay = match page {
            Ok(replay) => replay,
            Err(error) => {
                talos_logging::report_error(&error.context(format!(
                    "timeline subscription could not drain replay backlog for {}",
                    command.session_id
                )));
                send_subscription_closed(
                    tx,
                    TimelineSubscriptionCloseReason::ServerShutdown,
                    "event subscription replay failed",
                    None,
                )
                .await;
                return ControlFlow::Break(());
            }
        };
        for record in replay.events {
            send_record(subscriptions, tx, record, command, last_sent_seq).await?;
        }
        let Some(cursor) = replay.next_cursor else {
            return ControlFlow::Continue(());
        };
        page = subscriptions
            .replay_after_through(
                &command.session_id,
                Some(&TimelineEventId::from(cursor)),
                command.replay_limit,
                replay
                    .high_water_mark_event_id
                    .map(TimelineEventId::from)
                    .as_ref(),
            )
            .await;
    }
}

async fn send_record(
    subscriptions: &TimelineSubscriptionService,
    tx: &mpsc::Sender<TimelineSubscriptionMessage>,
    record: TimelineEvent,
    command: &TimelineSubscribeCommand,
    last_sent_seq: &mut i64,
) -> ControlFlow<()> {
    if record.event_seq <= *last_sent_seq {
        return ControlFlow::Continue(());
    }
    *last_sent_seq = record.event_seq;
    if !matches_turn_filter(&record, command.turn_id.as_deref()) {
        return ControlFlow::Continue(());
    }
    let terminal = record.event.is_terminal();
    let cleanup_notice = cleanup_error(&record.event).is_some();
    if tx
        .send(TimelineSubscriptionMessage::Event(Box::new(record)))
        .await
        .is_err()
    {
        return ControlFlow::Break(());
    }
    if cleanup_notice {
        check_observation(subscriptions, command, tx, *last_sent_seq).await?;
    }
    if command.close_on_terminal && terminal {
        send_subscription_closed(
            tx,
            TimelineSubscriptionCloseReason::Completed,
            "event subscription completed",
            None,
        )
        .await;
        return ControlFlow::Break(());
    }
    ControlFlow::Continue(())
}

fn cleanup_error(payload: &TimelineEventPayload) -> Option<&ApiError> {
    let TimelineEventPayload::SystemNotice(notice) = payload else {
        return None;
    };
    match &notice.notice.content {
        SystemNoticeContent::Error(error) if error.code == ErrorCode::RunCleanupUnconfirmed => {
            Some(error)
        }
        _ => None,
    }
}

async fn check_observation(
    subscriptions: &TimelineSubscriptionService,
    command: &TimelineSubscribeCommand,
    tx: &mpsc::Sender<TimelineSubscriptionMessage>,
    through: i64,
) -> ControlFlow<()> {
    match subscriptions.blocked_observation(command, through).await {
        Ok(None) => ControlFlow::Continue(()),
        Ok(Some(error)) => {
            let message = error.message.clone();
            send_subscription_closed(
                tx,
                TimelineSubscriptionCloseReason::Interrupted,
                &message,
                Some(error),
            )
            .await;
            ControlFlow::Break(())
        }
        Err(error) => {
            close_after_read_error(
                tx,
                &subscriptions.inner.stopped,
                &error,
                "Turn observation state requires recovery",
            )
            .await;
            ControlFlow::Break(())
        }
    }
}

async fn forward_automation(
    tx: &mpsc::Sender<TimelineSubscriptionMessage>,
    shared: &mut Option<SharedAutomationChanges>,
    session_id: &str,
    local: bool,
) -> ControlFlow<()> {
    if let Some(observer) = shared {
        match observer.observe(local).await {
            Ok(false) => return ControlFlow::Continue(()),
            Ok(true) => {}
            Err(error) => {
                close_after_read_error(
                    tx,
                    &observer.stopped,
                    &error,
                    "automation metadata requires refresh",
                )
                .await;
                return ControlFlow::Break(());
            }
        }
    }
    let change = AutomationChangedNotification {
        session_id: session_id.into(),
    };
    if tx
        .send(TimelineSubscriptionMessage::AutomationChanged(change))
        .await
        .is_err()
    {
        return ControlFlow::Break(());
    }
    ControlFlow::Continue(())
}

async fn recv_change<T: Clone>(
    receiver: &mut Option<broadcast::Receiver<T>>,
) -> Result<T, broadcast::error::RecvError> {
    receiver
        .as_mut()
        .expect("change branch requires a receiver")
        .recv()
        .await
}

fn matches_turn_filter(record: &TimelineEvent, turn_id: Option<&str>) -> bool {
    turn_id.is_none_or(|turn_id| record.event.identity().turn_id == turn_id)
}

async fn send_subscription_closed(
    tx: &mpsc::Sender<TimelineSubscriptionMessage>,
    reason: TimelineSubscriptionCloseReason,
    message: &str,
    error: Option<ApiError>,
) {
    let _ = tx
        .send(TimelineSubscriptionMessage::Closed(Box::new(
            TimelineSubscriptionClosed {
                reason,
                message: message.to_string(),
                error,
            },
        )))
        .await;
}

#[cfg(test)]
#[path = "subscription_tests.rs"]
mod tests;
