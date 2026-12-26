use std::sync::{Arc, Mutex};

use async_trait::async_trait;
use serde_json::json;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentTurnRef, AgentTurnStarted, TimelineCursorStatus,
    TimelineEvent, TimelineReplay,
};
use talos_app_protocol::errors::{NOT_INITIALIZED, PARSE_ERROR};
use talos_app_protocol::requests::ActorCredentials;
use talos_service::{
    Actor, TimelineSubscriptionCloseReason, TimelineSubscriptionClosed, TimelineSubscriptionMessage,
};
use talos_types::SubscribeTimelineRequest;
use tokio::io::{duplex, split, AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

use super::*;
use crate::application::{ApplicationResponse, ApplicationResult};
use crate::auth::ActorCredentialValidator;

#[derive(Default)]
struct MockApp {
    desktop_host: Option<Arc<talos_browser::NativeBrowser>>,
    blocked_remote: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    blocked_desktop: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    blocked_turn: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    connection_closed: Option<Arc<tokio::sync::Notify>>,
    blocked_deletion: Option<(Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>)>,
    dispatched: Mutex<Vec<String>>,
    dispatched_actors: Mutex<Vec<String>>,
    dispatched_auth_disabled: Mutex<Vec<bool>>,
    session_sources: Mutex<Vec<talos_types::talos::SessionSource>>,
    cancelled: Mutex<Vec<String>>,
    cancelled_turns: Mutex<Vec<String>>,
    cancelled_actors: Mutex<Vec<String>>,
    drained: Mutex<usize>,
    fail_drain: bool,
    live_subscriptions: bool,
    stream_txs: Mutex<Vec<mpsc::Sender<TimelineSubscriptionMessage>>>,
}

impl MockApp {
    fn record_dispatch(&self, method: &str, actor: &Actor) {
        self.dispatched
            .lock()
            .expect("dispatch lock")
            .push(method.to_string());
        self.dispatched_actors
            .lock()
            .expect("dispatch actor lock")
            .push(actor.user_id.clone());
        self.dispatched_auth_disabled
            .lock()
            .expect("dispatch auth-disabled lock")
            .push(actor.auth_disabled);
    }

    fn first_sender(&self) -> mpsc::Sender<TimelineSubscriptionMessage> {
        self.stream_txs
            .lock()
            .expect("stream tx lock")
            .first()
            .cloned()
            .expect("subscription sender")
    }
}

#[async_trait]
impl AppServerApplication for MockApp {
    fn close_connection(&self) {
        if let Some(closed) = &self.connection_closed {
            closed.notify_one();
        }
    }

    async fn dispatch(
        &self,
        actor: &Actor,
        request: talos_app_protocol::requests::ClientRequest,
    ) -> ApplicationResult<ApplicationResponse> {
        let blocked = match request.method {
            ClientMethod::ComputerList | ClientMethod::ModelList | ClientMethod::UserCurrent => {
                self.blocked_remote.as_ref()
            }
            ClientMethod::DesktopStreamOpen => self.blocked_desktop.as_ref(),
            ClientMethod::SessionDelete => self.blocked_deletion.as_ref(),
            _ => None,
        };
        if let Some((entered, release)) = blocked {
            entered.notify_one();
            release.notified().await;
        }
        self.record_dispatch(request.method.as_str(), actor);
        let (body, started_turn) = match request.params {
            ClientRequestParams::Browser(_) if self.desktop_host.is_some() => {
                use talos_browser::BrowserBackend;
                self.desktop_host
                    .as_ref()
                    .expect("host")
                    .open_local(actor.user_id.clone())
                    .await
                    .map_err(|error| error.to_api_error())?;
                (json!({"ok":true}), None)
            }
            ClientRequestParams::TurnStart(params) => (
                json!({
                    "requestId": "req-1",
                    "messageId": "msg-1",
                    "sessionId": params.session_id,
                    "turnId": "turn-1",
                    "status": "accepted",
                }),
                Some(AgentTurnRef::new("s1", "turn-1")),
            ),
            _ => (json!({ "ok": true }), None),
        };
        Ok(ApplicationResponse { body, started_turn })
    }

    async fn start_turn(
        &self,
        actor: &Actor,
        source: talos_types::talos::SessionSource,
        request: talos_types::StartTurnRequest,
    ) -> ApplicationResult<ApplicationResponse> {
        if let Some((entered, release)) = &self.blocked_turn {
            entered.notify_one();
            release.notified().await;
        }
        self.record_dispatch("turn/start", actor);
        self.session_sources
            .lock()
            .expect("session source lock")
            .push(source);
        Ok(ApplicationResponse {
            body: json!({
                "requestId": "req-1",
                "messageId": "msg-1",
                "sessionId": request.session_id,
                "turnId": "turn-1",
                "status": "accepted",
            }),
            started_turn: Some(AgentTurnRef::new("s1", "turn-1")),
        })
    }

    async fn subscribe_timeline_events(
        &self,
        _actor: &Actor,
        params: SubscribeTimelineRequest,
    ) -> ApplicationResult<talos_service::TimelineSubscription> {
        if !self.live_subscriptions {
            return Err(ApiError::new(ErrorCode::ResourceNotFound));
        }
        let (tx, events) = mpsc::channel(16);
        let subscription_id = {
            let mut stream_txs = self.stream_txs.lock().expect("stream tx lock");
            let subscription_id = format!("sub_mock_{}", stream_txs.len() + 1);
            stream_txs.push(tx);
            subscription_id
        };
        Ok(talos_service::TimelineSubscription {
            subscription_id,
            session_id: params.session_id,
            high_water_mark_event_id: None,
            replay: TimelineReplay {
                events: Vec::new(),
                high_water_mark_event_id: None,
                next_cursor: None,
                last_event_seq: 0,
                cursor_status: TimelineCursorStatus::FromBeginning,
            },
            events,
            has_live_turn: false,
        })
    }

    async fn cancel_active_turn(
        &self,
        actor: &Actor,
        session_id: &str,
        turn_id: &str,
    ) -> ApplicationResult<()> {
        self.cancelled
            .lock()
            .expect("cancel lock")
            .push(session_id.to_string());
        self.cancelled_turns
            .lock()
            .expect("cancel turn lock")
            .push(turn_id.to_string());
        self.cancelled_actors
            .lock()
            .expect("cancel actor lock")
            .push(actor.user_id.clone());
        Ok(())
    }

    async fn drain_background_tasks(
        &self,
        _timeout: std::time::Duration,
    ) -> talos_error::TalosResult<()> {
        *self.drained.lock().expect("drain lock") += 1;
        if self.fail_drain {
            return Err(TalosError::internal("injected drain failure"));
        }
        Ok(())
    }
}

struct RejectingValidator;

#[async_trait]
impl ActorCredentialValidator for RejectingValidator {
    fn validate_local(&self, _credentials: &ActorCredentials) -> ApplicationResult<Actor> {
        Err(ApiError::new(ErrorCode::Unauthenticated))
    }

    async fn validate(&self, _credentials: &ActorCredentials) -> ApplicationResult<Actor> {
        Err(ApiError::new(ErrorCode::Unauthenticated))
    }
}

struct ExistingTokenValidator;

#[async_trait]
impl ActorCredentialValidator for ExistingTokenValidator {
    async fn validate(&self, credentials: &ActorCredentials) -> ApplicationResult<Actor> {
        self.validate_local(credentials)
    }
    fn validate_local(&self, credentials: &ActorCredentials) -> ApplicationResult<Actor> {
        match &credentials.credential {
            talos_app_protocol::requests::ActorCredential::ExistingSessionToken { token }
                if token == "user-token" =>
            {
                Ok(Actor::regular("user-1"))
            }
            _ => Err(ApiError::new(ErrorCode::Unauthenticated)),
        }
    }
}

#[tokio::test]
async fn incompatible_protocol_is_rejected_before_business_dispatch() {
    let mut request: serde_json::Value =
        serde_json::from_str(&initialize_request("secret")).unwrap();
    request["params"]["capabilities"]["protocol_version"] = json!({"major": 0, "minor": 3});
    let output = run_with_input(format!("{request}\n{}", session_read_request())).await;
    let messages = parse_output(&output);
    assert_eq!(
        messages[0]["error"]["code"],
        talos_app_protocol::errors::INVALID_PARAMS.as_i32()
    );
    assert_eq!(messages[1]["error"]["code"], NOT_INITIALIZED.as_i32());
}

fn assert_failure_logged(log: &str) {
    assert_eq!(log.matches("application failure").count(), 1);
    assert!(log.contains("backtrace_status=Captured"));
}

#[tokio::test]
async fn request_before_initialize_returns_not_initialized() {
    let (output, log) = capture_runtime_logs(run_with_input(session_read_request())).await;
    let messages = parse_output(&output);
    assert_eq!(messages[0]["error"]["code"], NOT_INITIALIZED.as_i32());
    assert_failure_logged(&log);
}

#[tokio::test]
async fn malformed_line_returns_parse_error_and_keeps_running() {
    let (output, log) = capture_runtime_logs(run_with_input(format!(
        "{{\n{}",
        initialize_request("secret")
    )))
    .await;
    let messages = parse_output(&output);
    assert_eq!(messages[0]["error"]["code"], PARSE_ERROR.as_i32());
    assert_eq!(result_data(&messages[1])["protocol_version"]["major"], 0);
    assert_failure_logged(&log);
}

async fn capture_runtime_logs<T>(operation: impl std::future::Future<Output = T>) -> (T, String) {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("runtime.log");
    // Nextest runs each test in its own process, matching the production logger lifetime.
    let guard = talos_logging::init_with_config(
        talos_logging::LoggingConfig {
            file: Some(path.to_string_lossy().into_owned()),
            stdout: false,
            rotation: None, // Keep diagnostic-only fixtures on their explicit single-file sink.
            ..Default::default()
        },
        "UTC",
    )
    .unwrap();
    let result = operation.await;
    drop(guard);
    (result, std::fs::read_to_string(path).unwrap())
}

#[tokio::test]
async fn incoming_jsonl_frame_respects_the_configured_byte_limit() {
    let initialize = initialize_request("secret");
    let max_incoming_frame_bytes = initialize.len();
    let (output, log) = capture_runtime_logs(
        RuntimeTestHarness::new()
            .max_frame_bytes(max_incoming_frame_bytes)
            .run(format!(
                "{initialize}{}\n",
                "x".repeat(max_incoming_frame_bytes + 1)
            )),
    )
    .await;
    let messages = parse_output(&output);

    assert_eq!(result_data(&messages[0])["protocol_version"]["major"], 0);
    assert_eq!(messages[1]["error"]["code"], PARSE_ERROR.as_i32());
    assert_failure_logged(&log);
}

#[tokio::test]
async fn invalid_utf8_is_reported_once_and_keeps_the_numeric_protocol_envelope() {
    let (output, log) = capture_runtime_logs(run_with_reader(&b"\xff\n"[..])).await;
    assert_eq!(
        parse_output(&output),
        vec![json!({
            "jsonrpc": "2.0", "id": null,
            "error": { "code": PARSE_ERROR.as_i32(), "message": "The app-server request is not valid UTF-8." }
        })]
    );
    assert_failure_logged(&log);
    assert!(log.contains("sources=0: invalid utf-8"));
}

#[tokio::test]
async fn input_io_failure_retains_its_private_source_without_disclosing_it() {
    struct FailedReader;
    impl AsyncRead for FailedReader {
        fn poll_read(
            self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            _buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            std::task::Poll::Ready(Err(std::io::Error::other("private-input-sentinel")))
        }
    }
    let (output, log) = capture_runtime_logs(run_with_reader(FailedReader)).await;
    assert_eq!(
        parse_output(&output),
        vec![json!({
            "jsonrpc": "2.0", "id": null,
            "error": { "code": PARSE_ERROR.as_i32(), "message": "Failed to read the app-server request stream." }
        })]
    );
    assert_failure_logged(&log);
    assert!(log.contains("sources=0: private-input-sentinel"));
    assert!(log.contains("Internal"));
}

async fn run_with_reader(reader: impl AsyncRead + Unpin) -> String {
    let (mut client, writer) = duplex(16 * 1024);
    let mut output = String::new();
    let (result, read) = tokio::join!(
        run_jsonl(
            reader,
            writer,
            Arc::new(MockApp::default()),
            Arc::new(ExistingTokenValidator),
            AppServerConfig::default()
        ),
        client.read_to_string(&mut output),
    );
    result.unwrap();
    read.unwrap();
    output
}

#[tokio::test]
async fn invalid_credentials_return_unauthorized() {
    let output = RuntimeTestHarness::new()
        .validator(Arc::new(RejectingValidator))
        .auth_enabled()
        .run(format!(
            "{}{}",
            initialize_request("secret"),
            session_read_request_with_actor_token("bad")
        ))
        .await;
    let messages = parse_output(&output);

    assert_eq!(result_error(&messages[1])["code"], "unauthenticated");
}

#[tokio::test]
async fn dispatches_request_after_initialize() {
    let app = Arc::new(MockApp::default());
    let output = run_with_app(
        format!("{}{}", initialize_request("secret"), session_read_request()),
        app.clone(),
    )
    .await;
    let messages = parse_output(&output);

    assert!(result_data(&messages[1])["ok"].as_bool().unwrap_or(false));
    assert_eq!(
        app.dispatched.lock().expect("dispatch lock").as_slice(),
        &["session/get"]
    );
}

#[tokio::test]
async fn auth_disabled_dispatches_business_requests_as_anonymous() {
    let app = Arc::new(MockApp::default());
    let output = run_with_app(
        format!("{}{}", initialize_request("secret"), session_read_request()),
        app.clone(),
    )
    .await;
    let messages = parse_output(&output);

    assert!(result_data(&messages[1])["ok"].as_bool().unwrap_or(false));
    assert_eq!(
        app.dispatched_actors
            .lock()
            .expect("dispatch actor lock")
            .as_slice(),
        &["anonymous"]
    );
    assert_eq!(
        app.dispatched_auth_disabled
            .lock()
            .expect("dispatch auth-disabled lock")
            .as_slice(),
        &[true]
    );
}

#[tokio::test]
async fn auth_enabled_requires_request_actor_credentials_after_initialize() {
    let app = Arc::new(MockApp::default());
    let output = RuntimeTestHarness::new()
        .app(app.clone())
        .auth_enabled()
        .run(format!(
            "{}{}",
            initialize_request("secret"),
            session_read_request()
        ))
        .await;
    let messages = parse_output(&output);

    assert_eq!(result_error(&messages[1])["code"], "unauthenticated");
    assert!(app.dispatched.lock().expect("dispatch lock").is_empty());
}

#[tokio::test]
async fn auth_enabled_allows_session_cache_read_after_local_initialize() {
    let app = Arc::new(MockApp::default());
    let output = RuntimeTestHarness::new()
        .app(app.clone())
        .auth_enabled()
        .run(format!(
            "{}{}",
            initialize_request("secret"),
            auth_session_read_request()
        ))
        .await;
    let messages = parse_output(&output);

    assert!(result_data(&messages[1])["ok"].as_bool().unwrap_or(false));
    assert_eq!(
        app.dispatched_actors
            .lock()
            .expect("dispatch actor lock")
            .as_slice(),
        &["anonymous"]
    );
}

#[tokio::test]
async fn auth_enabled_dispatches_with_existing_session_token_credentials() {
    let app = Arc::new(MockApp::default());
    let output = RuntimeTestHarness::new()
        .app(app.clone())
        .auth_enabled()
        .run(format!(
            "{}{}",
            initialize_request("secret"),
            session_read_request_with_actor_token("user-token")
        ))
        .await;
    let messages = parse_output(&output);

    assert!(result_data(&messages[1])["ok"].as_bool().unwrap_or(false));
    assert_eq!(
        app.dispatched.lock().expect("dispatch lock").as_slice(),
        &["session/get"]
    );
    assert_eq!(
        app.dispatched_actors
            .lock()
            .expect("dispatch actor lock")
            .as_slice(),
        &["user-1"]
    );
}

#[tokio::test]
async fn owned_turn_shutdown_uses_business_request_actor() {
    let app = Arc::new(MockApp::default());
    let output = run_with_app(
        format!("{}{}", initialize_request("secret"), turn_start_request()),
        app.clone(),
    )
    .await;
    let messages = parse_output(&output);

    assert_eq!(result_data(&messages[1])["sessionId"], "s1");
    assert_eq!(
        app.cancelled.lock().expect("cancel lock").as_slice(),
        &["s1"]
    );
    assert_eq!(
        app.cancelled_turns
            .lock()
            .expect("cancel turn lock")
            .as_slice(),
        &["turn-1"]
    );
    assert_eq!(
        app.cancelled_actors
            .lock()
            .expect("cancel actor lock")
            .as_slice(),
        &["anonymous"]
    );
}

#[tokio::test]
async fn turn_start_uses_initialized_client_kind_as_session_source() {
    let app = Arc::new(MockApp::default());
    let output = run_with_app(
        format!(
            "{}{}",
            initialize_request_for_kind("desktop"),
            turn_start_request()
        ),
        app.clone(),
    )
    .await;
    let messages = parse_output(&output);

    assert_eq!(result_data(&messages[1])["sessionId"], "s1");
    assert_eq!(
        app.session_sources
            .lock()
            .expect("session source lock")
            .as_slice(),
        &[talos_types::talos::SessionSource::desktop()]
    );
}

#[tokio::test]
async fn stdio_reports_failed_background_drain_after_flushing_responses() {
    let app = Arc::new(MockApp {
        fail_drain: true,
        ..Default::default()
    });
    let (mut output, writer) = duplex(4096);
    let error = run_jsonl(
        &b"invalid json\n"[..],
        writer,
        app.clone(),
        Arc::new(RejectingValidator),
        AppServerConfig::default(),
    )
    .await
    .unwrap_err();
    assert_eq!(error.code, AppServerErrorCode::InternalError);
    assert_eq!(*app.drained.lock().unwrap(), 1);
    let mut response = String::new();
    output.read_to_string(&mut response).await.unwrap();
    assert!(response.contains("error"));
}

#[tokio::test]
async fn idle_subscription_does_not_block_shutdown_after_background_drain() {
    let app = Arc::new(MockApp {
        live_subscriptions: true,
        ..Default::default()
    });

    let output = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        run_with_app(
            format!(
                "{}{}{}",
                initialize_request("secret"),
                initialized_notification(),
                event_subscribe_request()
            ),
            app.clone(),
        ),
    )
    .await
    .expect("run_jsonl should not hang on idle subscription");
    let messages = parse_output(&output);

    assert_eq!(result_data(&messages[1])["sessionId"], "s1");
    assert_eq!(*app.drained.lock().expect("drain lock"), 1);
}

#[tokio::test]
async fn event_unsubscribe_stops_only_target_subscription() {
    let (app, mut connection) = TestConnection::subscribe(&[2, 3]).await;

    let initialize = connection.response().await;
    let first_subscribe = connection.response().await;
    let second_subscribe = connection.response().await;
    assert_eq!(result_data(&initialize)["protocol_version"]["major"], 0);
    assert_eq!(result_data(&first_subscribe)["sessionId"], "s1");
    assert_eq!(result_data(&second_subscribe)["sessionId"], "s1");

    let first_subscription_id = result_data(&first_subscribe)["subscriptionId"]
        .as_str()
        .expect("first subscription id")
        .to_string();
    let second_subscription_id = result_data(&second_subscribe)["subscriptionId"]
        .as_str()
        .expect("second subscription id")
        .to_string();
    assert_ne!(first_subscription_id, second_subscription_id);

    let senders = app.stream_txs.lock().expect("stream tx lock").clone();
    assert_eq!(senders.len(), 2);
    senders[0]
        .send(TimelineSubscriptionMessage::Event(Box::new(
            timeline_event("ev_1", 1),
        )))
        .await
        .expect("send first subscription event");
    senders[1]
        .send(TimelineSubscriptionMessage::Event(Box::new(
            timeline_event("ev_2", 2),
        )))
        .await
        .expect("send second subscription event");

    let first_notification = connection.response().await;
    let second_notification = connection.response().await;
    assert_eq!(
        first_notification["params"]["subscriptionId"],
        first_subscription_id
    );
    assert_eq!(first_notification["params"]["event"]["eventId"], "ev_1");
    assert_eq!(
        second_notification["params"]["subscriptionId"],
        second_subscription_id
    );
    assert_eq!(second_notification["params"]["event"]["eventId"], "ev_2");

    connection
        .send(&event_unsubscribe_request(4, &first_subscription_id))
        .await;
    let unsubscribe = connection.response().await;
    assert_eq!(
        result_data(&unsubscribe)["subscriptionId"],
        first_subscription_id
    );
    assert!(result_data(&unsubscribe)["unsubscribed"]
        .as_bool()
        .unwrap_or(false));

    assert!(senders[0]
        .send(TimelineSubscriptionMessage::Event(Box::new(
            timeline_event("ev_3", 3)
        )))
        .await
        .is_err());
    senders[1]
        .send(TimelineSubscriptionMessage::Event(Box::new(
            timeline_event("ev_4", 4),
        )))
        .await
        .expect("second subscription should remain active");
    let remaining_notification = connection.response().await;
    assert_eq!(
        remaining_notification["params"]["subscriptionId"],
        second_subscription_id
    );
    assert_eq!(remaining_notification["params"]["event"]["eventId"], "ev_4");

    connection.finish().await;
}

async fn assert_subscription_close(
    reason: TimelineSubscriptionCloseReason,
    message: &str,
    expected_reason: &str,
) {
    let (app, mut connection) = TestConnection::subscribe(&[2]).await;
    let _initialize = connection.response().await;
    let subscribe = connection.response().await;
    let subscription_id = result_data(&subscribe)["subscriptionId"]
        .as_str()
        .expect("subscription id")
        .to_string();
    app.first_sender()
        .send(TimelineSubscriptionMessage::Closed(Box::new(
            TimelineSubscriptionClosed {
                error: None,
                reason,
                message: message.to_string(),
            },
        )))
        .await
        .expect("send subscription close");
    let notification = connection.response().await;
    assert_eq!(notification["method"], "subscription/terminated");
    assert_eq!(notification["params"]["subscriptionId"], subscription_id);
    assert_eq!(notification["params"]["sessionId"], "s1");
    assert_eq!(notification["params"]["reason"], expected_reason);
    assert_eq!(notification["params"]["message"], message);
    connection.finish().await;
}

#[tokio::test]
async fn closed_subscription_sends_completed_notification() {
    assert_subscription_close(
        TimelineSubscriptionCloseReason::Completed,
        "event subscription completed",
        "completed",
    )
    .await;
}

#[tokio::test]
async fn forwarded_terminations_preserve_all_reasons_messages_and_errors() {
    use talos_gateway::TimelineSubscriptionCloseReason as Reason;
    for (reason, wire) in [
        (Reason::Completed, "completed"),
        (Reason::Interrupted, "interrupted"),
        (Reason::ServerShutdown, "server_shutdown"),
        (Reason::SessionDeleted, "session_deleted"),
        (Reason::Lagged, "lagged"),
        (Reason::SlowConsumer, "slow_consumer"),
    ] {
        let (app, mut connection) = TestConnection::subscribe(&[2]).await;
        let _initialize = connection.response().await;
        let _subscribe = connection.response().await;
        let closed = TimelineSubscriptionClosed {
            reason,
            message: format!("remote {wire}"),
            error: Some(talos_error::ApiError::new(
                talos_error::ErrorCode::ServiceUnavailable,
            )),
        };
        app.first_sender()
            .send(TimelineSubscriptionMessage::Closed(Box::new(
                closed.clone(),
            )))
            .await
            .unwrap();
        let notification = connection.response().await;
        let params = &notification["params"];
        assert_eq!(params["reason"], wire);
        assert_eq!(params["message"], closed.message);
        assert_eq!(params["error"], serde_json::to_value(closed.error).unwrap());
        connection.finish().await;
    }
}

#[tokio::test]
async fn live_changes_include_the_originating_subscription() {
    let (app, mut connection) = TestConnection::subscribe(&[2]).await;
    let _initialize = connection.response().await;
    let subscribe = connection.response().await;
    let id = &result_data(&subscribe)["subscriptionId"];
    app.first_sender()
        .send(TimelineSubscriptionMessage::MessageQueueChanged(
            talos_types::MessageQueueChangedNotification {
                session_id: "s1".to_string(),
                revision: 7,
            },
        ))
        .await
        .expect("send message queue change");
    let notification = connection.response().await;
    assert_eq!(notification["method"], "messageQueue/changed");
    assert_eq!(
        notification["params"],
        json!({ "subscriptionId": id, "sessionId": "s1", "revision": 7 })
    );
    for (message, method) in [
        (
            TimelineSubscriptionMessage::AutomationChanged(
                talos_types::AutomationChangedNotification {
                    session_id: "s1".into(),
                },
            ),
            "automation/changed",
        ),
        (
            TimelineSubscriptionMessage::ActiveTurnChanged(Box::new(
                talos_agent_api::SessionActiveTurnChangedNotification {
                    session_id: "s1".into(),
                    state: talos_agent_api::SessionActiveTurnStatus {
                        active_turn: None,
                        latest_event_id: None,
                    },
                },
            )),
            "session/activeTurnChanged",
        ),
    ] {
        app.first_sender().send(message).await.unwrap();
        let notification = connection.response().await;
        assert_eq!(notification["method"], method);
        assert_eq!(&notification["params"]["subscriptionId"], id);
        assert_eq!(notification["params"]["sessionId"], "s1");
    }
    connection.finish().await;
}

#[tokio::test]
async fn lagged_subscription_close_is_not_reported_as_completed() {
    assert_subscription_close(
        TimelineSubscriptionCloseReason::Lagged,
        "subscription lagged behind retained live events",
        "lagged",
    )
    .await;
}

struct TestConnection {
    input: tokio::io::WriteHalf<tokio::io::DuplexStream>,
    output: tokio::io::Lines<BufReader<tokio::io::ReadHalf<tokio::io::DuplexStream>>>,
    runtime: tokio::task::JoinHandle<ProtocolResult<()>>,
}

impl TestConnection {
    fn new(
        capacity: usize,
        app: Arc<MockApp>,
        validator: Arc<dyn ActorCredentialValidator>,
        config: AppServerConfig,
    ) -> Self {
        let (client, server) = duplex(capacity);
        let (reader, writer) = split(server);
        let runtime = tokio::spawn(run_jsonl(reader, writer, app, validator, config));
        let (output, input) = split(client);
        Self {
            input,
            output: BufReader::new(output).lines(),
            runtime,
        }
    }

    async fn subscribe(ids: &[u64]) -> (Arc<MockApp>, Self) {
        let app = Arc::new(MockApp {
            live_subscriptions: true,
            ..Default::default()
        });
        let mut connection = Self::new(
            16 * 1024,
            app.clone(),
            Arc::new(ExistingTokenValidator),
            AppServerConfig::default(),
        );
        let mut frames = initialize_request("secret") + &initialized_notification();
        for &id in ids {
            frames.push_str(&event_subscribe_request_with_id(id));
        }
        connection.send(&frames).await;
        (app, connection)
    }

    async fn send(&mut self, frames: &str) {
        self.input
            .write_all(frames.as_bytes())
            .await
            .expect("write requests");
    }

    async fn finish(mut self) {
        self.input.shutdown().await.expect("shutdown input");
        self.runtime
            .await
            .expect("server join")
            .expect("server run");
    }

    async fn response(&mut self) -> serde_json::Value {
        read_output_line(&mut self.output).await
    }
}

struct RuntimeTestHarness {
    app: Arc<MockApp>,
    validator: Arc<dyn ActorCredentialValidator>,
    config: AppServerConfig,
    max_incoming_frame_bytes: usize,
}

impl RuntimeTestHarness {
    fn new() -> Self {
        Self {
            app: Arc::new(MockApp::default()),
            validator: Arc::new(ExistingTokenValidator),
            config: AppServerConfig::default(),
            max_incoming_frame_bytes: DEFAULT_MAX_INCOMING_FRAME_BYTES,
        }
    }

    fn app(mut self, app: Arc<MockApp>) -> Self {
        self.app = app;
        self
    }

    fn validator(mut self, validator: Arc<dyn ActorCredentialValidator>) -> Self {
        self.validator = validator;
        self
    }

    fn auth_enabled(mut self) -> Self {
        self.config.auth_enabled = true;
        self
    }

    fn max_frame_bytes(mut self, bytes: usize) -> Self {
        self.max_incoming_frame_bytes = bytes;
        self
    }

    async fn run(self, input: String) -> String {
        let (mut client, server) = duplex(16 * 1024);
        let (server_read, server_write) = split(server);
        let server_task = tokio::spawn(run_jsonl_with_max_frame_bytes(
            server_read,
            server_write,
            self.app,
            self.validator,
            self.config,
            self.max_incoming_frame_bytes,
        ));
        client
            .write_all(input.as_bytes())
            .await
            .expect("write input");
        client.shutdown().await.expect("shutdown input");
        let mut output = String::new();
        client
            .read_to_string(&mut output)
            .await
            .expect("read output");
        server_task.await.expect("server join").expect("server run");
        output
    }
}

async fn run_with_input(input: String) -> String {
    RuntimeTestHarness::new().run(input).await
}

async fn run_with_app(input: String, app: Arc<MockApp>) -> String {
    RuntimeTestHarness::new().app(app).run(input).await
}

fn rpc_frame(id: Option<u64>, method: &str, params: Option<serde_json::Value>) -> String {
    let mut frame = serde_json::Map::new();
    frame.insert("jsonrpc".into(), json!("2.0"));
    if let Some(id) = id {
        frame.insert("id".into(), json!(id));
    }
    frame.insert("method".into(), json!(method));
    if let Some(params) = params {
        frame.insert("params".into(), params);
    }
    format!("{}\n", serde_json::Value::Object(frame))
}

fn initialize_request(_token: &str) -> String {
    initialize_request_for_kind("sdk")
}

fn initialize_request_for_kind(kind: &str) -> String {
    rpc_frame(
        Some(1),
        "initialize",
        Some(json!({
            "client_info": { "name": "test", "version": "0.1.5", "kind": kind },
            "capabilities": {
                "protocol_version": ProtocolVersion::CURRENT,
                "supports_server_requests": false,
                "supports_event_replay": true
            }
        })),
    )
}

fn session_read_request() -> String {
    rpc_frame(Some(2), "session/get", Some(json!({ "sessionId": "s1" })))
}

fn session_read_request_with_actor_token(token: &str) -> String {
    format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "session/get",
            "actor_credentials": {
                "credential": {
                    "type": "existing_session_token",
                    "token": token
                }
            },
            "params": { "sessionId": "s1" }
        })
    )
}

fn auth_session_read_request() -> String {
    rpc_frame(Some(2), "auth/session/read", Some(json!({})))
}

fn turn_start_request() -> String {
    rpc_frame(
        Some(2),
        "turn/start",
        Some(json!({
            "sessionId": "s1",
            "input": { "content": [{ "type": "text", "text": "hello" }] },
            "modelSelection": null,
            "userPermissionMode": null,
            "projectId": null,
            "currentDirectory": null,
            "clientRequestId": "request-1"
        })),
    )
}

fn initialized_notification() -> String {
    rpc_frame(None, "initialized", None)
}

fn event_subscribe_request() -> String {
    event_subscribe_request_with_id(2)
}

fn event_subscribe_request_with_id(id: u64) -> String {
    rpc_frame(
        Some(id),
        "event/subscribe",
        Some(json!({
            "sessionId": "s1",
            "turnId": null,
            "sinceEventId": null,
            "replayLimit": 1,
            "closeWhenIdle": null,
            "closeOnTerminal": null
        })),
    )
}

fn event_unsubscribe_request(id: u64, subscription_id: &str) -> String {
    rpc_frame(
        Some(id),
        "event/unsubscribe",
        Some(json!({ "subscriptionId": subscription_id })),
    )
}

async fn read_output_line<R>(output: &mut tokio::io::Lines<BufReader<R>>) -> serde_json::Value
where
    R: tokio::io::AsyncRead + Unpin,
{
    let line = output
        .next_line()
        .await
        .expect("read output line")
        .expect("output line");
    serde_json::from_str(&line).expect("json output line")
}

fn timeline_event(event_id: &str, event_seq: i64) -> TimelineEvent {
    let event = AgentEvent {
        identity: AgentTurnRef::new("s1", "turn-1"),
        sequence: event_seq as u64,
        occurred_at: 100 + event_seq,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    TimelineEvent {
        event_id: event_id.to_string(),
        event_seq,
        persisted_at: 100 + event_seq,
        event: talos_agent_api::TimelineEventPayload::Agent(event),
    }
}

fn parse_output(output: &str) -> Vec<serde_json::Value> {
    output
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect()
}

fn result_data(message: &serde_json::Value) -> &serde_json::Value {
    assert_eq!(message["result"]["status"], "success");
    &message["result"]["data"]
}

fn result_error(message: &serde_json::Value) -> &serde_json::Value {
    assert_eq!(message["result"]["status"], "error");
    &message["result"]["error"]
}
#[tokio::test]
async fn disconnected_output_retains_the_io_source_as_an_internal_failure() {
    let (writer, reader) = tokio::io::duplex(64);
    drop(reader);
    let (tx, rx) = tokio::sync::mpsc::channel(1);
    tx.send(super::OutgoingMessage::Notification(
        talos_app_protocol::jsonrpc::JsonRpcNotification::new("fixture", None),
    ))
    .await
    .unwrap();
    drop(tx);
    let error = super::write_loop(writer, rx).await.unwrap_err();
    assert_eq!(error.error_code(), talos_error::ErrorCode::InternalError);
    assert!(std::error::Error::source(&error)
        .unwrap()
        .is::<std::io::Error>());
}

#[path = "runtime/desktop_host_tests.rs"]
mod desktop_host_tests;

#[path = "runtime/request_admission_tests.rs"]
mod request_admission_tests;

#[path = "runtime/request_scheduler_tests.rs"]
mod request_scheduler_tests;
