use std::{ops::ControlFlow, sync::Arc, time::Duration};

use crate::{automation::goal_loop::SessionAutomationService, TimelineEventService};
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

    pub(crate) fn set_shared_home(&mut self, shared_home: bool) {
        self.shared_home = shared_home;
    }

    pub async fn subscribe(
        &self,
        params: TimelineSubscribeCommand,
    ) -> TalosResult<TimelineSubscription> {
        self.subscribe_inner(params, None, None, None).await
    }

    /// Merge metadata invalidations into the existing authorized Session stream.
    /// Changes do not advance the canonical replay cursor or execute any work.
    pub async fn subscribe_with_changes(
        &self,
        params: TimelineSubscribeCommand,
        queue_changes: broadcast::Receiver<MessageQueueChangedNotification>,
        automation_changes: Option<broadcast::Receiver<AutomationChangedNotification>>,
        automation: Option<Arc<SessionAutomationService>>,
    ) -> TalosResult<TimelineSubscription> {
        self.subscribe_inner(params, Some(queue_changes), automation_changes, automation)
            .await
    }

    async fn subscribe_inner(
        &self,
        params: TimelineSubscribeCommand,
        queue_changes: Option<broadcast::Receiver<MessageQueueChangedNotification>>,
        automation_changes: Option<broadcast::Receiver<AutomationChangedNotification>>,
        automation: Option<Arc<SessionAutomationService>>,
    ) -> TalosResult<TimelineSubscription> {
        let live_events = self.subscribe_live_events();
        let active_changes = self.inner.active_tx.subscribe();
        // An idle snapshot must precede the replay cut so it cannot hide a terminal fact.
        let has_live_turn = self
            .inner
            .get_active_turn(&params.session_id)
            .await?
            .is_some_and(|active| {
                params
                    .turn_id
                    .as_deref()
                    .is_none_or(|turn| turn == active.identity.turn_id)
            });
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
        let automation = automation.filter(|_| self.shared_home);
        let automation_snapshot = match &automation {
            Some(service) => Some(service.snapshot(&params.session_id).await?),
            None => None,
        };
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
            automation,
            automation_snapshot,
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
            .get_active_turn(&command.session_id)
            .await?
            .filter(|active| active.identity.turn_id == turn && active.last_event_seq <= through)
        else {
            return Ok(None);
        };
        Ok(self
            .inner
            .turn_notices(std::slice::from_ref(&active.identity), through)
            .await?
            .into_iter()
            .rev()
            .filter(|record| record.event_seq >= active.last_event_seq)
            .find_map(|record| cleanup_error(&record.event).cloned()))
    }

    pub(super) fn event_service(&self) -> &TimelineEventService {
        &self.inner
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
    automation: Option<Arc<SessionAutomationService>>,
    automation_snapshot: Option<talos_types::SessionAutomationSnapshot>,
}

fn spawn_subscription_stream(
    params: SubscriptionStreamParams,
) -> mpsc::Receiver<TimelineSubscriptionMessage> {
    let (tx, rx) = mpsc::channel(256);
    tokio::spawn(async move {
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
            automation,
            mut automation_snapshot,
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
            let _ = send_subscription_closed(
                &tx,
                TimelineSubscriptionCloseReason::Completed,
                "event subscription completed",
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
                if let Some(service) = &automation {
                    match service.snapshot(session_id).await {
                        Ok(snapshot) if Some(&snapshot) != automation_snapshot.as_ref() => {
                            automation_snapshot = Some(snapshot);
                            let change = AutomationChangedNotification { session_id: session_id.to_owned() };
                            if tx.send(TimelineSubscriptionMessage::AutomationChanged(change)).await.is_err() { return; }
                        }
                        Ok(_) => {}
                        Err(error) => talos_logging::report_error(&error),
                    }
                }
                const PAGE: usize = 128;
                let records = match subscriptions.inner.committed_events_after(session_id, last_sent_seq, PAGE).await {
                    Ok(records) if records.is_empty() => continue,
                    Ok(records) => records,
                    Err(error) => {
                        talos_logging::report_error(&error);
                        let _ = send_subscription_closed(&tx, TimelineSubscriptionCloseReason::ServerShutdown, "event subscription replay failed").await;
                        return;
                    }
                };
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
                        talos_logging::report_error(&error);
                        let _ = send_subscription_closed(&tx, TimelineSubscriptionCloseReason::Lagged, "active Turn display requires recovery").await;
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
                        let _ = send_subscription_closed(&tx, TimelineSubscriptionCloseReason::Lagged, "active Turn display requires recovery").await;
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
                    let _ = send_subscription_closed(
                        &tx,
                        TimelineSubscriptionCloseReason::Lagged,
                        "subscription lagged behind retained live events",
                    )
                    .await;
                    return;
                }
                Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                    let _ = send_subscription_closed(
                        &tx,
                        TimelineSubscriptionCloseReason::ServerShutdown,
                        "event source closed",
                    )
                    .await;
                    return;
                }
            },
            automation_change = recv_change(&mut automation_changes), if automation_changes.is_some() => {
                match automation_change {
                    Ok(change) if change.session_id == session_id => {
                        if tx.send(TimelineSubscriptionMessage::AutomationChanged(change)).await.is_err() { return; }
                    }
                    Ok(_) => {}
                    Err(broadcast::error::RecvError::Lagged(_)) => {
                        let _ = send_subscription_closed(&tx, TimelineSubscriptionCloseReason::Lagged, "automation metadata requires refresh").await;
                        return;
                    }
                    Err(broadcast::error::RecvError::Closed) => {
                        let _ = send_subscription_closed(&tx, TimelineSubscriptionCloseReason::ServerShutdown, "automation metadata source closed").await;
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
                        let _ = send_subscription_closed(
                            &tx,
                            TimelineSubscriptionCloseReason::Lagged,
                            "subscription lagged behind message queue changes",
                        )
                        .await;
                        return;
                    }
                    Err(tokio::sync::broadcast::error::RecvError::Closed) => {
                        let _ = send_subscription_closed(
                            &tx,
                            TimelineSubscriptionCloseReason::ServerShutdown,
                            "message queue event source closed",
                        )
                        .await;
                        return;
                    }
                }
            }
            }
        }
    });
    rx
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
                let _ = send_subscription_closed(
                    tx,
                    TimelineSubscriptionCloseReason::ServerShutdown,
                    "event subscription replay failed",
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
    let terminal = record
        .event
        .agent_event()
        .is_some_and(|agent| agent.payload.is_terminal());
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
        let _ = send_subscription_closed(
            tx,
            TimelineSubscriptionCloseReason::Completed,
            "event subscription completed",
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
            let _ = tx
                .send(TimelineSubscriptionMessage::Closed(
                    TimelineSubscriptionClosed {
                        reason: TimelineSubscriptionCloseReason::Interrupted,
                        message: error.message.clone(),
                        error: Some(error),
                    },
                ))
                .await;
            ControlFlow::Break(())
        }
        Err(error) => {
            talos_logging::report_error(&error);
            let _ = send_subscription_closed(
                tx,
                TimelineSubscriptionCloseReason::Lagged,
                "Turn observation state requires recovery",
            )
            .await;
            ControlFlow::Break(())
        }
    }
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
) -> Result<(), mpsc::error::SendError<TimelineSubscriptionMessage>> {
    tx.send(TimelineSubscriptionMessage::Closed(
        TimelineSubscriptionClosed {
            reason,
            message: message.to_string(),
            error: None,
        },
    ))
    .await
}

#[cfg(test)]
#[path = "subscription_tests.rs"]
mod tests;
