use super::*;
use talos_agent_api::TimelineSubscriptionMessage;

/// Preserve the original scope. A later Computer selection must not redirect release.
pub(super) struct SubscriptionCleanup {
    pub(super) stdin: std::sync::Weak<Mutex<ChildStdin>>,
    pub(super) actor_credentials: Option<ActorCredentials>,
    pub(super) computer_id: Option<String>,
}

impl SubscriptionCleanup {
    pub(super) async fn unsubscribe(self, id: String) {
        let Some(stdin) = self.stdin.upgrade() else {
            return;
        };
        use talos_app_protocol::jsonrpc::{JsonRpcRequest, RequestId};
        let mut request = JsonRpcRequest::new(
            RequestId::String(format!("unsubscribe-{id}")),
            "event/unsubscribe",
            Some(serde_json::json!({"subscriptionId": id})),
        );
        request.actor_credentials = self.actor_credentials;
        request.computer_id = self.computer_id;
        if let Err(error) = super::request::write_frame(&stdin, &request).await {
            talos_logging::report_error(&error);
        }
    }

    pub(super) fn monitor(
        self,
        streams: &Arc<Mutex<HashMap<String, SubscriptionStream>>>,
        id: String,
        route: &mut SubscriptionStream,
    ) {
        let (release, mut signal) = oneshot::channel();
        route.release = Some(release);
        let main = route.sender.clone();
        let streams = Arc::downgrade(streams);
        tokio::spawn(async move {
            let release = tokio::select! {
                biased;
                signal = &mut signal => signal.is_ok(),
                _ = main.closed() => {
                    let Some(streams) = streams.upgrade() else { return };
                    let mut routes = streams.lock().await;
                    // A concurrent lag report can remove this route while we wait for the lock.
                    if routes.get(&id).is_some_and(|route| route.sender.same_channel(&main)) {
                        routes.remove(&id);
                        true
                    } else {
                        signal.try_recv().is_ok()
                    }
                }
            };
            drop(main);
            if release {
                self.unsubscribe(id).await;
            }
        });
    }
}

pub(super) async fn dispatch_timeline_event(
    subscription_senders: &Arc<Mutex<HashMap<String, SubscriptionStream>>>,
    subscription_id: &str,
    event: TimelineEvent,
) {
    let mut streams = subscription_senders.lock().await;
    let Some(stream) = streams.get_mut(subscription_id) else {
        return;
    };
    if event.event.identity().session_id != stream.session_id {
        return;
    }
    if let Err(error) = stream.sender.try_send(event) {
        if matches!(error, mpsc::error::TrySendError::Full(_)) {
            stream.terminate(crate::contract::lagged());
        } else {
            stream.unsubscribe();
        }
        streams.remove(subscription_id);
    }
}

impl SubscriptionStream {
    fn unsubscribe(&mut self) {
        if let Some(release) = self.release.take() {
            let _ = release.send(());
        }
    }

    fn terminate(&mut self, closed: SubscriptionTerminatedEvent) {
        self.unsubscribe();
        if let Some(close) = self.close.take() {
            let _ = close.send(closed);
        }
    }
}

pub(super) async fn dispatch_message_queue_change(
    subscription_senders: &Arc<Mutex<HashMap<String, SubscriptionStream>>>,
    subscription_id: &str,
    change: talos_types::MessageQueueChangedNotification,
) {
    let mut streams = subscription_senders.lock().await;
    let Some(stream) = streams.get_mut(subscription_id) else {
        return;
    };
    if stream.session_id != change.session_id {
        return;
    }
    if let Some(closed) =
        MessageQueueChangeStream::try_publish(&stream.message_queue_sender, change)
    {
        stream.terminate(closed);
        streams.remove(subscription_id);
    }
}

pub(super) async fn dispatch_automation_change(
    subscription_senders: &Arc<Mutex<HashMap<String, SubscriptionStream>>>,
    subscription_id: &str,
    change: talos_types::AutomationChangedNotification,
) {
    let mut streams = subscription_senders.lock().await;
    let Some(stream) = streams.get_mut(subscription_id) else {
        return;
    };
    if stream.session_id != change.session_id {
        return;
    }
    if let Some(closed) = AutomationChangeStream::try_publish(&stream.automation_sender, change) {
        stream.terminate(closed);
        streams.remove(subscription_id);
    }
}

impl AppServerClient {
    pub(super) async fn open_remote_timeline(
        &mut self,
        request: SubscribeTimelineRequest,
    ) -> TalosResult<TimelineStreamSubscription> {
        let (response, messages) = self.open_remote_timeline_messages(request).await?;
        self.computer_http
            .as_ref()
            .expect("Computer HTTP transport")
            .tasks
            .open(response, messages)
    }

    /// Preserve SSE order and all volatile changes for a downstream transport.
    /// Dropping the stream cancels the HTTP read without an extra forwarding task.
    pub async fn open_remote_timeline_messages(
        &self,
        request: SubscribeTimelineRequest,
    ) -> TalosResult<(
        SubscribeTimelineResponse,
        impl futures_util::Stream<Item = TimelineSubscriptionMessage> + Send + 'static,
    )> {
        let http = self
            .computer_http
            .as_ref()
            .ok_or_else(|| TalosError::internal("A remote timeline requires Computer HTTP."))?;
        http.require_user_auth()?;
        let mut url = http
            .origin
            .join("v1/sessions/")
            .map_err(super::request::http_error)?;
        url.path_segments_mut()
            .map_err(|_| TalosError::internal("Invalid product origin."))?
            .pop_if_empty()
            .push(&request.session_id)
            .push("events");
        {
            let mut query = url.query_pairs_mut();
            if let Some(cursor) = &request.since_event_id {
                query.append_pair("after_event_id", cursor);
            }
            if let Some(turn) = &request.turn_id {
                query.append_pair("turn_id", turn);
            }
            if let Some(close) = request.close_on_terminal {
                query.append_pair("close_on_terminal", if close { "true" } else { "false" });
            }
            if let Some(limit) = request.replay_limit {
                query.append_pair("limit", &limit.to_string());
            }
            query.append_pair(
                "close_when_idle",
                if request.close_when_idle.unwrap_or(false) {
                    "true"
                } else {
                    "false"
                },
            );
        }
        use crate::computer_routes::{ProductScope, SessionRead};
        let scope = if http.routes.is_some() {
            ProductScope::Session(SessionRead::events(&request.session_id)?)
        } else {
            ProductScope::Computer
        };
        let response = http
            .send_scoped(
                http.authorized(
                    http.client
                        .get(url)
                        .header(reqwest::header::ACCEPT, "text/event-stream"),
                ),
                scope,
            )
            .await?;
        if !response.status().is_success() {
            let body = response.json().await.map_err(super::request::http_error)?;
            return super::response::decode_api_response(body).and_then(|_| {
                Err(TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "Talos Server subscription was rejected.",
                ))
            });
        }
        let mut response = response;
        let fence = response
            .extensions_mut()
            .remove::<super::routes::StreamFence>()
            .unwrap_or_default();
        let messages = futures_util::stream::unfold(
            Some(RemoteTimeline {
                fence,
                response,
                pending: Vec::new(),
            }),
            |state| async move {
                let mut source = state?;
                let message = source.next_message().await.unwrap_or_else(|error| {
                    talos_logging::report_error(&error);
                    TimelineSubscriptionMessage::Closed(Box::new(SubscriptionTerminatedEvent {
                        reason: SubscriptionTerminatedReason::Interrupted,
                        message: "Remote timeline disconnected.".into(),
                        error: Some(error.to_api_error()),
                    }))
                });
                let finished = matches!(message, TimelineSubscriptionMessage::Closed(_));
                Some((message, (!finished).then_some(source)))
            },
        );
        Ok((
            SubscribeTimelineResponse {
                subscription_id: uuid::Uuid::new_v4().to_string(),
                session_id: request.session_id,
                high_water_mark_event_id: None,
            },
            messages,
        ))
    }
}

struct RemoteTimeline {
    fence: super::routes::StreamFence,
    response: reqwest::Response,
    pending: Vec<u8>,
}

impl RemoteTimeline {
    async fn next_message(&mut self) -> TalosResult<TimelineSubscriptionMessage> {
        self.fence.guard(std::future::ready(())).await?;
        let pending = &mut self.pending;
        loop {
            let delimiter = pending
                .windows(2)
                .position(|bytes| bytes == b"\n\n")
                .map(|index| (index, 2))
                .or_else(|| {
                    pending
                        .windows(4)
                        .position(|bytes| bytes == b"\r\n\r\n")
                        .map(|index| (index, 4))
                });
            let Some((end, delimiter)) = delimiter else {
                let chunk = self
                    .fence
                    .guard(self.response.chunk())
                    .await?
                    .map_err(super::request::http_error)?
                    .ok_or_else(|| {
                        TalosError::new(
                            talos_error::ErrorCode::ServiceUnavailable,
                            "Remote timeline closed without a termination event.",
                        )
                    })?;
                pending.extend_from_slice(&chunk);
                if pending.len() > 16 * 1024 * 1024 {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "The product event exceeds the subscription limit.",
                    ));
                }
                continue;
            };
            let frame = String::from_utf8(pending.drain(..end + delimiter).collect())
                .map_err(super::request::http_error)?;
            let mut name = "message";
            let mut data = Vec::new();
            for line in frame.lines() {
                if let Some(value) = line.strip_prefix("event:") {
                    name = value.trim_start();
                }
                if let Some(value) = line.strip_prefix("data:") {
                    data.push(value.strip_prefix(' ').unwrap_or(value));
                }
            }
            if data.is_empty() {
                continue;
            }
            let data = data.join("\n");
            use TimelineSubscriptionMessage as Message;
            return match name {
                "messageQueue/changed" => {
                    serde_json::from_str(&data).map(Message::MessageQueueChanged)
                }
                "automation/changed" => serde_json::from_str(&data).map(Message::AutomationChanged),
                "subscription/terminated" => serde_json::from_str(&data).map(Message::Closed),
                "session/activeTurnChanged" => {
                    serde_json::from_str(&data).map(Message::ActiveTurnChanged)
                }
                _ => serde_json::from_str(&data).map(Message::Event),
            }
            .map_err(super::request::http_error);
        }
    }
}
