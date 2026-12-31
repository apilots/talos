use super::*;

pub(super) fn spawn_stdout_reader(
    stdout: ChildStdout,
    pending_responses: PendingResponses,
    subscription_senders: Arc<Mutex<HashMap<String, SubscriptionStream>>>,
    events_tx: mpsc::Sender<TimelineEvent>,
    notifications_tx: mpsc::Sender<TimelineEventNotification>,
) {
    tokio::spawn(async move {
        let mut reader = BufReader::new(stdout);
        loop {
            let mut line = String::new();
            let read_result = reader.read_line(&mut line).await;
            let bytes = match read_result {
                Ok(bytes) => bytes,
                Err(error) => {
                    response::fail_pending_responses(&pending_responses, error.to_string());
                    break;
                }
            };
            if bytes == 0 {
                response::fail_pending_responses(
                    &pending_responses,
                    "app-server stdout closed".to_string(),
                );
                break;
            }

            let message = match serde_json::from_str::<JsonRpcMessage>(line.trim_end()) {
                Ok(message) => message,
                Err(error) => {
                    response::fail_pending_responses(&pending_responses, error.to_string());
                    break;
                }
            };

            match message {
                JsonRpcMessage::Response(response) => {
                    if let RequestId::Number(id) = response.id {
                        let pending = pending_responses
                            .lock()
                            .expect("app-server pending responses")
                            .remove(&id);
                        if let Some(pending) = pending {
                            complete_response(
                                pending,
                                response::decode_api_response(response.result),
                                &subscription_senders,
                            )
                            .await;
                        }
                    }
                }
                JsonRpcMessage::Error(error) => {
                    if let Some(RequestId::Number(id)) = error.id {
                        if let Some(pending) = pending_responses
                            .lock()
                            .expect("app-server pending responses")
                            .remove(&id)
                        {
                            let _ = pending
                                .sender
                                .send(Err(response::map_app_server_error(error.error)));
                        }
                    }
                }
                JsonRpcMessage::Notification(notification) => {
                    if let Ok(Some(terminated)) =
                        response::decode_subscription_terminated(&notification)
                    {
                        let mut streams = subscription_senders.lock().await;
                        if let Some(stream) = streams.remove(&terminated.subscription_id) {
                            if let Some(close) = stream.close {
                                let _ = close.send(SubscriptionTerminatedEvent {
                                    reason: terminated.reason,
                                    message: terminated.message,
                                    error: terminated.error,
                                });
                            }
                        }
                        continue;
                    }
                    if let Ok(Some(change)) = response::decode_message_queue_changed(&notification)
                    {
                        dispatch_message_queue_change(
                            &subscription_senders,
                            &change.subscription_id,
                            change.change,
                        )
                        .await;
                        continue;
                    }
                    if let Ok(Some(change)) = response::decode_automation_changed(&notification) {
                        dispatch_automation_change(
                            &subscription_senders,
                            &change.subscription_id,
                            change.change,
                        )
                        .await;
                        continue;
                    }
                    let Ok(Some(notification)) = response::decode_event_notification(notification)
                    else {
                        continue;
                    };
                    let subscription_id = notification.subscription_id.clone();
                    let event = notification.event.clone();
                    dispatch_timeline_event(&subscription_senders, &subscription_id, event.clone())
                        .await;
                    match notifications_tx.try_send(notification) {
                        Ok(()) => {}
                        Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {}
                        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => break,
                    }
                    match events_tx.try_send(event) {
                        Ok(()) => {}
                        Err(tokio::sync::mpsc::error::TrySendError::Full(_)) => {}
                        Err(tokio::sync::mpsc::error::TrySendError::Closed(_)) => break,
                    }
                }
                JsonRpcMessage::Request(_) => {}
            }
        }
        subscription_senders.lock().await.clear();
    });
}
/// Register an owned event route before reading any notifications that follow
/// its response on stdout. Raw subscriptions never create a route.
pub(super) async fn complete_response(
    pending: PendingResponse,
    result: TalosResult<Value>,
    subscription_senders: &Arc<Mutex<HashMap<String, SubscriptionStream>>>,
) {
    let PendingResponse {
        sender,
        stream,
        cleanup,
    } = pending;
    if let (Some(cleanup), Ok(value)) = (cleanup, &result) {
        let Ok(response) = serde_json::from_value::<SubscribeTimelineResponse>(value.clone())
        else {
            let _ = sender.send(Err(TalosError::internal(
                "Invalid app-server subscription response.",
            )));
            return;
        };
        let id = response.subscription_id;
        if let Some(mut route) = stream.filter(|route| response.session_id == route.session_id) {
            let mut streams = subscription_senders.lock().await;
            if sender.send(result).is_ok() {
                cleanup.monitor(subscription_senders, id.clone(), &mut route);
                streams.insert(id, route);
                return;
            }
        } else {
            let _ = sender.send(Err(TalosError::internal(
                "Invalid app-server subscription response.",
            )));
        }
        tokio::spawn(cleanup.unsubscribe(id));
    } else {
        let _ = sender.send(result);
    }
}

use talos_app_protocol::jsonrpc::RequestId;
