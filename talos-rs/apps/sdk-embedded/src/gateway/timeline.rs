//! Bridge product Timeline subscriptions to the embedded SDK streams.
use super::*;

impl EmbeddedServerClient {
    pub(super) async fn open_embedded_timeline_stream(
        &mut self,
        request: SubscribeTimelineRequest,
    ) -> TalosResult<TimelineStreamSubscription> {
        let subscription = self
            .runtime
            .gateway
            .open_timeline_subscription(&self.account.actor, request)
            .await?;
        bridge_timeline(
            &self.account.subscriptions,
            subscription.response(),
            subscription.events,
        )
    }
}

fn bridge_timeline(
    readers: &talos_sdk::TimelineReaders,
    response: talos_types::SubscribeTimelineResponse,
    mut events: tokio::sync::mpsc::Receiver<TimelineSubscriptionMessage>,
) -> TalosResult<TimelineStreamSubscription> {
    readers.open(
        response,
        futures_util::stream::poll_fn(move |cx| events.poll_recv(cx)),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use talos_app_protocol::events::SubscriptionTerminatedReason;
    use talos_gateway::{TimelineSubscriptionCloseReason, TimelineSubscriptionClosed};

    fn response() -> talos_types::SubscribeTimelineResponse {
        talos_types::SubscribeTimelineResponse {
            subscription_id: "sub".into(),
            session_id: "session".into(),
            high_water_mark_event_id: None,
        }
    }

    #[tokio::test]
    async fn dropped_change_receivers_do_not_mask_the_timeline_close_error() {
        let (tx, rx) = tokio::sync::mpsc::channel(3);
        let readers = talos_sdk::TimelineReaders::default();
        let subscription = bridge_timeline(&readers, response(), rx).unwrap();
        let mut stream = subscription.stream;
        drop(subscription.message_queue_changes);
        drop(subscription.automation_changes);
        tx.send(TimelineSubscriptionMessage::MessageQueueChanged(
            talos_types::MessageQueueChangedNotification {
                session_id: "session".into(),
                revision: 1,
            },
        ))
        .await
        .unwrap();
        tx.send(TimelineSubscriptionMessage::AutomationChanged(
            talos_types::AutomationChangedNotification {
                session_id: "session".into(),
            },
        ))
        .await
        .unwrap();
        let closed = TimelineSubscriptionClosed {
            reason: TimelineSubscriptionCloseReason::ServerShutdown,
            message: "server stopped".into(),
            error: Some(talos_error::ApiError::new(
                talos_error::ErrorCode::ServiceUnavailable,
            )),
        };
        tx.send(TimelineSubscriptionMessage::Closed(Box::new(
            closed.clone(),
        )))
        .await
        .unwrap();
        tx.closed().await;
        assert_eq!(*stream.recv_with_termination().await.unwrap_err(), closed);
    }

    #[tokio::test]
    async fn dropping_timeline_cancels_its_idle_source_without_closing_a_peer() {
        let (tx, rx) = tokio::sync::mpsc::channel(1);
        let (peer_tx, peer_rx) = tokio::sync::mpsc::channel(1);
        let readers = talos_sdk::TimelineReaders::default();
        let subscription = bridge_timeline(&readers, response(), rx).unwrap();
        let peer = bridge_timeline(
            &readers,
            talos_types::SubscribeTimelineResponse {
                subscription_id: "peer".into(),
                ..response()
            },
            peer_rx,
        )
        .unwrap();
        drop(subscription.stream);
        tokio::time::timeout(std::time::Duration::from_secs(2), tx.closed())
            .await
            .unwrap();
        assert!(tx.is_closed());
        assert!(!peer_tx.is_closed());
        drop(peer);
        peer_tx.closed().await;
    }

    #[tokio::test]
    async fn full_change_stream_terminates_without_blocking_timeline() {
        let (tx, rx) = tokio::sync::mpsc::channel(257);
        let readers = talos_sdk::TimelineReaders::default();
        let mut subscription = bridge_timeline(&readers, response(), rx).unwrap();
        for _ in 0..257 {
            tx.send(TimelineSubscriptionMessage::AutomationChanged(
                talos_types::AutomationChangedNotification {
                    session_id: "session".into(),
                },
            ))
            .await
            .unwrap();
        }
        tokio::time::timeout(std::time::Duration::from_secs(2), tx.closed())
            .await
            .unwrap();
        assert_eq!(
            subscription
                .stream
                .recv_with_termination()
                .await
                .unwrap_err()
                .reason,
            SubscriptionTerminatedReason::Lagged
        );
        assert!(tx.is_closed());
    }
}
