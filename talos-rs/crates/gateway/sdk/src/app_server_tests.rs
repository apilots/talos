use super::credentials::actor_credentials_for_method;
use super::*;
use bytes::Bytes;
use std::collections::BTreeMap;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentTurnRef, AgentTurnStarted, TimelineEvent,
};
use talos_app_protocol::jsonrpc::{JsonRpcRequest, RequestId};
use talos_types::ModelListRequest;

#[test]
fn skips_cached_actor_credentials_for_local_session_methods() {
    let credentials = Some(ActorCredentials {
        credential: ActorCredential::ExistingSessionToken {
            token: "cloud-token".to_string(),
        },
    });

    assert_eq!(
        actor_credentials_for_method("initialize", &credentials),
        None
    );
    assert_eq!(
        actor_credentials_for_method("auth/session/read", &credentials),
        None
    );
    assert_eq!(
        actor_credentials_for_method("auth/session/clear", &credentials),
        None
    );
    assert_eq!(
        actor_credentials_for_method("auth/login/start", &credentials),
        None
    );
    assert_eq!(
        actor_credentials_for_method("auth/login/status", &credentials),
        None
    );
    assert_eq!(
        actor_credentials_for_method("auth/login/cancel", &credentials),
        None
    );
    assert_eq!(
        actor_credentials_for_method("session/list", &credentials),
        credentials
    );
}

#[test]
fn touches_cached_session_only_for_business_methods() {
    for method in ["swarm/get", "swarm/board/list", "swarm/decide"] {
        assert!(is_business_method(method));
    }
    assert!(!is_business_method("initialize"));
    assert!(!is_business_method("auth/session/read"));
    assert!(!is_business_method("auth/session/clear"));
    assert!(!is_business_method("auth/login/start"));
    assert!(!is_business_method("auth/login/status"));
    assert!(!is_business_method("auth/login/cancel"));
    assert!(is_business_method("user/current"));
    assert!(is_business_method("profile/read"));
    assert!(is_business_method("session/list"));
}

#[test]
fn file_upload_params_use_canonical_padded_base64() {
    let params = files::file_upload_params(
        talos_types::FileUploadRequest {
            filename: "note.txt".to_string(),
            scope: talos_types::FileScope::Personal,
            tags: Vec::new(),
            metadata: BTreeMap::new(),
        },
        Bytes::from_static(b"ab"),
    );

    assert_eq!(params.data_base64, "YWI=");
    assert_eq!(params.request.filename, "note.txt");
}

#[test]
fn decodes_message_queue_change_notification_without_timeline_event() {
    let notification = JsonRpcNotification::new(
        "messageQueue/changed",
        Some(
            serde_json::json!({ "subscriptionId": "sub-1", "sessionId": "session-1", "revision": 6 }),
        ),
    );

    assert_eq!(
        response::decode_message_queue_changed(&notification).expect("notification should decode"),
        Some(talos_app_protocol::events::SubscribedMessageQueueChanged {
            subscription_id: "sub-1".into(),
            change: talos_types::MessageQueueChangedNotification {
                session_id: "session-1".to_string(),
                revision: 6,
            }
        })
    );
}

#[test]
fn decodes_slash_timeline_notification() {
    let expected = talos_app_protocol::events::TimelineEventNotification {
        subscription_id: "sub-1".to_string(),
        event: timeline_event("ev_1", 1),
    };
    let notification = JsonRpcNotification::new(
        "timeline/turn/started",
        Some(serde_json::to_value(&expected).expect("notification should serialize")),
    );

    let decoded = response::decode_event_notification(notification)
        .expect("notification should decode")
        .expect("timeline method should be recognized");

    assert_eq!(decoded.subscription_id, expected.subscription_id);
    assert_eq!(decoded.event.event_id, expected.event.event_id);
    assert_eq!(decoded.event.event, expected.event.event);
}

#[tokio::test]
async fn rejected_cached_credentials_preserve_the_original_request_error() {
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("start local pipe fixture");
    let mut client = test_app_server_client(/*use_cloud_session_cache*/ true);
    client.stdin = child.stdin.take().map(|stdin| Arc::new(Mutex::new(stdin)));
    client.actor_credentials = Some(existing_session_credentials("expired-token".to_string()));
    let expected = TalosError::from_source(
        talos_error::ErrorCode::Unauthenticated,
        "The login session has expired.",
        std::io::Error::other("private authentication diagnostic"),
    );
    let pending = client.pending_responses.clone();
    let mut lines = BufReader::new(child.stdout.take().expect("fixture stdout")).lines();
    let response_error = expected.clone();
    let respond = async move {
        let line = lines
            .next_line()
            .await
            .expect("read request")
            .expect("request line");
        let request: talos_app_protocol::jsonrpc::JsonRpcRequest =
            serde_json::from_str(&line).expect("request frame");
        let talos_app_protocol::jsonrpc::RequestId::Number(id) = request.id else {
            panic!("numeric SDK request ID");
        };
        pending
            .lock()
            .unwrap()
            .remove(&id)
            .expect("pending request")
            .sender
            .send(Err(response_error))
            .expect("request receiver");
    };
    let (result, ()) = tokio::join!(client.request_value("session/list", ()), respond);
    let error = result.expect_err("expired login must fail");
    assert_eq!(error.to_api_error(), expected.to_api_error());
    assert!(std::ptr::eq(error.backtrace(), expected.backtrace()));
    assert!(client.actor_credentials.is_none());
    drop(client.stdin.take());
    child.wait().await.expect("fixture exit");
}

#[tokio::test]
async fn cold_cached_session_verifies_token_before_sync_status() {
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut client = test_app_server_client(true);
    client.stdin = child.stdin.take().map(|stdin| Arc::new(Mutex::new(stdin)));
    let pending = client.pending_responses.clone();
    let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
    let token = "cached-token";
    let cache = AuthSessionReadResponse {
        session: Some(talos_types::AuthSessionSnapshot {
            schema_version: 1,
            cloud_api_base_url: "https://cloud.example".into(),
            access_token: token.into(),
            token_type: "Bearer".into(),
            expires_at_ms: None,
            last_used_at_ms: "0".into(),
            user: talos_types::AuthSessionUserSnapshot {
                user_id: "user-1".into(),
                username: "ada".into(),
                email: None,
                role: talos_auth::UserRole::User,
                r#type: talos_auth::UserType::Pro,
            },
        }),
    };
    let rejected = TalosError::new(
        talos_error::ErrorCode::Unauthenticated,
        "The login session has expired.",
    );
    let respond = async {
        for (method, credentials, response) in [
            (
                "auth/session/read",
                None,
                Ok(serde_json::to_value(cache).unwrap()),
            ),
            (
                "user/current",
                Some(existing_session_credentials(token.into())),
                Err(rejected.clone()),
            ),
        ] {
            let request: JsonRpcRequest =
                serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
            assert_eq!(request.method, method);
            assert_eq!(request.actor_credentials, credentials);
            let RequestId::Number(id) = request.id else {
                panic!("numeric SDK request ID");
            };
            pending
                .lock()
                .unwrap()
                .remove(&id)
                .unwrap()
                .sender
                .send(response)
                .unwrap();
        }
    };
    let (result, ()) = tokio::join!(client.restore_cloud_session_candidate(), respond);
    assert_eq!(result.unwrap_err().to_api_error(), rejected.to_api_error());
    assert!(client.actor_credentials.is_none());
    drop(client.stdin.take());
    child.wait().await.unwrap();
}

#[tokio::test]
async fn slow_plugin_requests_accept_delayed_responses_without_extending_other_requests() {
    for method in ["plugin/install", "plugin/update", "session/list"] {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut client = test_app_server_client(false);
        client.stdin = child.stdin.take().map(|stdin| Arc::new(Mutex::new(stdin)));
        let pending = client.pending_responses.clone();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        {
            let mut request = std::pin::pin!(client.request_value(method, ()));
            let line = tokio::select! {
                result = &mut request => panic!("request completed before its response: {result:?}"),
                line = lines.next_line() => line.unwrap().unwrap(),
            };
            let frame: JsonRpcRequest = serde_json::from_str(&line).unwrap();
            let RequestId::Number(id) = frame.id else {
                panic!("numeric request ID")
            };
            tokio::time::pause();
            tokio::time::advance(Duration::from_secs(31)).await;
            let state = std::future::poll_fn(|context| {
                std::task::Poll::Ready(std::future::Future::poll(request.as_mut(), context))
            })
            .await;
            if method == "session/list" {
                assert!(matches!(state, std::task::Poll::Ready(Err(_))));
                assert!(pending.lock().unwrap().is_empty());
            } else {
                assert!(
                    state.is_pending(),
                    "Plugin preparation may exceed 30 seconds"
                );
                let expected = serde_json::json!({"accepted": true});
                pending
                    .lock()
                    .unwrap()
                    .remove(&id)
                    .unwrap()
                    .sender
                    .send(Ok(expected.clone()))
                    .unwrap();
                assert_eq!(request.await.unwrap(), expected);
            }
            tokio::time::resume();
        }
        drop(client.stdin.take());
        child.wait().await.unwrap();
    }
}

#[tokio::test]
async fn cloud_login_uses_the_returned_token_for_the_next_business_request() {
    for use_cache in [false, true] {
        let mut child = Command::new("cat")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut client = test_app_server_client(use_cache);
        client.stdin = child.stdin.take().map(|stdin| Arc::new(Mutex::new(stdin)));
        let pending = client.pending_responses.clone();
        let mut lines = BufReader::new(child.stdout.take().unwrap()).lines();
        let login = authenticated_login_response("issued-login-token");
        let CloudLoginStatusResponse::Authenticated { ref user, .. } = login else {
            unreachable!();
        };
        let current_user = serde_json::json!({"user": user});
        let respond = async move {
            for (method, response) in [
                ("auth/login/status", serde_json::to_value(login).unwrap()),
                ("user/current", current_user),
            ] {
                let request: JsonRpcRequest =
                    serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
                assert_eq!(request.method, method);
                if method == "user/current" {
                    assert_eq!(
                        request.actor_credentials,
                        Some(existing_session_credentials("issued-login-token".into()))
                    );
                }
                let RequestId::Number(id) = request.id else {
                    panic!("numeric SDK request ID");
                };
                pending
                    .lock()
                    .unwrap()
                    .remove(&id)
                    .unwrap()
                    .sender
                    .send(Ok(response))
                    .unwrap();
            }
        };
        let requests = async {
            client
                .cloud_login_status(CloudLoginStatusRequest {
                    login_id: "login-1".into(),
                })
                .await?;
            client.current_user(UserCurrentRequest {}).await
        };
        let (result, ()) = tokio::join!(requests, respond);
        assert_eq!(result.unwrap().user.user_id, "user-1");
        drop(client.stdin.take());
        child.wait().await.unwrap();
    }
}

#[tokio::test]
async fn dispatch_timeline_event_routes_only_matching_subscription() {
    let subscription_senders = Arc::new(Mutex::new(HashMap::new()));
    let (first_tx, mut first_rx) = mpsc::channel(4);
    let (second_tx, mut second_rx) = mpsc::channel(4);
    let (first_queue_tx, _first_queue_rx) = mpsc::channel(4);
    let (second_queue_tx, _second_queue_rx) = mpsc::channel(4);
    {
        let mut streams = subscription_senders.lock().await;
        streams.insert(
            "sub-1".to_string(),
            SubscriptionStream {
                release: None,
                close: None,
                session_id: "session-1".to_string(),
                sender: first_tx,
                automation_sender: mpsc::channel(4).0,
                message_queue_sender: first_queue_tx,
            },
        );
        streams.insert(
            "sub-2".to_string(),
            SubscriptionStream {
                release: None,
                close: None,
                session_id: "session-1".to_string(),
                sender: second_tx,
                automation_sender: mpsc::channel(4).0,
                message_queue_sender: second_queue_tx,
            },
        );
    }

    dispatch_timeline_event(&subscription_senders, "sub-1", timeline_event("ev_1", 1)).await;

    assert_eq!(first_rx.recv().await.expect("first event").event_id, "ev_1");
    assert!(second_rx.try_recv().is_err());
}

#[tokio::test]
async fn stdout_delivers_immediate_close_only_to_owned_subscription() {
    use talos_app_protocol::events::{
        SubscriptionTerminatedNotification, SubscriptionTerminatedReason,
    };
    for owned in [true, false] {
        let response = SubscribeTimelineResponse {
            subscription_id: "sub-1".into(),
            session_id: "session-1".into(),
            high_water_mark_event_id: None,
        };
        let response_frame = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": talos_types::ApiResponse::Success { data: response },
        });
        let event_frame = serde_json::to_string(&JsonRpcNotification::new(
            "timeline/turn/started",
            Some(
                serde_json::to_value(TimelineEventNotification {
                    subscription_id: "sub-1".into(),
                    event: timeline_event("ev_1", 1),
                })
                .unwrap(),
            ),
        ))
        .unwrap();
        let close_frame = serde_json::to_string(&JsonRpcNotification::new(
            "subscription/terminated",
            Some(
                serde_json::to_value(SubscriptionTerminatedNotification {
                    subscription_id: "sub-1".into(),
                    session_id: "session-1".into(),
                    reason: SubscriptionTerminatedReason::Interrupted,
                    message: "Execution cleanup remains unconfirmed.".into(),
                    error: Some(
                        TalosError::new(
                            talos_error::ErrorCode::RunCleanupUnconfirmed,
                            "Execution cleanup remains unconfirmed.",
                        )
                        .to_api_error(),
                    ),
                })
                .unwrap(),
            ),
        ))
        .unwrap();
        let mut child = Command::new("sh")
            .args([
                "-c",
                r#"IFS= read -r request; printf '%s
' "$1" "$2" "$3"; IFS= read -r stop"#,
                "fixture",
                &response_frame.to_string(),
                &event_frame,
                &close_frame,
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .unwrap();
        let mut client = test_app_server_client(false);
        client.stdin = child.stdin.take().map(|stdin| Arc::new(Mutex::new(stdin)));
        let (events_tx, events) = mpsc::channel(4);
        let (notifications_tx, notifications) = mpsc::channel(4);
        client.events = events;
        client.notifications = notifications;
        spawn_stdout_reader(
            child.stdout.take().unwrap(),
            client.pending_responses.clone(),
            client.subscription_senders.clone(),
            events_tx,
            notifications_tx,
        );
        let request = SubscribeTimelineRequest {
            session_id: "session-1".into(),
            turn_id: Some("turn-1".into()),
            since_event_id: None,
            replay_limit: None,
            close_when_idle: None,
            close_on_terminal: Some(true),
        };
        tokio::time::timeout(Duration::from_secs(3), async {
            if owned {
                let mut subscription = client.open_timeline_stream(request).await.unwrap();
                assert_eq!(subscription.stream.recv().await.unwrap().event_id, "ev_1");
                let error = subscription.stream.recv().await.unwrap_err();
                assert!(error.is_code(talos_error::ErrorCode::RunCleanupUnconfirmed));
            } else {
                assert_eq!(
                    client
                        .subscribe_timeline(request)
                        .await
                        .unwrap()
                        .subscription_id,
                    "sub-1"
                );
            }
            assert_eq!(client.events.recv().await.unwrap().event_id, "ev_1");
            assert!(client.subscription_senders.lock().await.is_empty());
            assert!(client.pending_responses.lock().unwrap().is_empty());
        })
        .await
        .unwrap();
        drop(client.stdin.take());
        child.wait().await.unwrap();
    }
}

#[tokio::test]
async fn cancelling_open_timeline_drops_the_pending_route() {
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut client = test_app_server_client(false);
    client.stdin = child.stdin.take().map(|stdin| Arc::new(Mutex::new(stdin)));
    client.select_computer(Some("origin".into()));
    let mut requests = BufReader::new(child.stdout.take().unwrap()).lines();
    {
        let mut opening = std::pin::pin!(client.open_timeline_stream(SubscribeTimelineRequest {
            session_id: "session-1".into(),
            turn_id: None,
            since_event_id: None,
            replay_limit: None,
            close_when_idle: None,
            close_on_terminal: None,
        }));
        tokio::select! {
            result = &mut opening => panic!("unexpected request completion: {}", result.is_ok()),
            line = requests.next_line() => assert!(line.unwrap().unwrap().contains("event/subscribe")),
        }
    }
    client.select_computer(Some("another".into()));
    let pending = client.pending_responses.lock().unwrap().remove(&1).unwrap();
    assert!(pending.stream.is_none());
    stdout::complete_response(pending, Ok(serde_json::json!({"sessionId":"session-1","subscriptionId":"late","highWaterMarkEventId":null})), &client.subscription_senders).await;
    assert!(client.subscription_senders.lock().await.is_empty());
    let release = tokio::time::timeout(Duration::from_secs(3), requests.next_line())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let release: JsonRpcRequest = serde_json::from_str(&release).unwrap();
    assert_eq!(release.method, "event/unsubscribe");
    assert_eq!(release.computer_id.as_deref(), Some("origin"));
    assert_eq!(release.params.unwrap()["subscriptionId"], "late");
    drop(client.stdin.take());
    child.wait().await.unwrap();
}

#[tokio::test]
async fn message_queue_change_closes_a_lagged_sdk_subscription() {
    let subscription_senders = Arc::new(Mutex::new(HashMap::new()));
    let (timeline_tx, mut timeline_rx) = mpsc::channel(1);
    let (queue_tx, _queue_rx) = mpsc::channel(1);
    queue_tx
        .try_send(talos_types::MessageQueueChangedNotification {
            session_id: "session-1".to_string(),
            revision: 1,
        })
        .expect("fill queue channel");
    subscription_senders.lock().await.insert(
        "sub-1".to_string(),
        SubscriptionStream {
            release: None,
            close: None,
            session_id: "session-1".to_string(),
            sender: timeline_tx,
            automation_sender: mpsc::channel(4).0,
            message_queue_sender: queue_tx,
        },
    );

    dispatch_message_queue_change(
        &subscription_senders,
        "sub-1",
        talos_types::MessageQueueChangedNotification {
            session_id: "session-1".to_string(),
            revision: 2,
        },
    )
    .await;

    assert!(subscription_senders.lock().await.is_empty());
    assert!(timeline_rx.recv().await.is_none());
}

fn timeline_event(event_id: &str, event_seq: i64) -> TimelineEvent {
    TimelineEvent {
        event_id: event_id.to_string(),
        event_seq,
        persisted_at: event_seq,
        event: talos_agent_api::TimelineEventPayload::Agent(AgentEvent {
            identity: AgentTurnRef::new("session-1", "turn-1"),
            sequence: event_seq as u64,
            occurred_at: event_seq,
            payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
        }),
    }
}

fn test_app_server_client(use_cloud_session_cache: bool) -> AppServerClient {
    let (_events_tx, events) = mpsc::channel(1);
    let (_notifications_tx, notifications) = mpsc::channel(1);
    AppServerClient {
        computer_http: None,
        computer_id: None,
        ownership: AppServerOwnership::BorrowedProcess,
        child: None,
        stdin: None,
        next_id: 1,
        pending_responses: Default::default(),
        subscription_senders: Arc::new(Mutex::new(HashMap::new())),
        events,
        notifications,
        actor_credentials: None,
        use_cloud_session_cache,
    }
}

fn authenticated_login_response(access_token: &str) -> CloudLoginStatusResponse {
    CloudLoginStatusResponse::Authenticated {
        user: talos_auth::UserDto {
            user_id: "user-1".to_string(),
            username: "ada".to_string(),
            email: None,
            role: talos_auth::UserRole::User,
            r#type: talos_auth::UserType::Pro,
            disabled: false,
            created_at: 0,
            updated_at: 0,
        },
        token_type: "Bearer".to_string(),
        access_token: access_token.to_string(),
    }
}

#[test]
fn decodes_automation_invalidation_separately_from_timeline() {
    let notification = talos_app_protocol::JsonRpcNotification::new(
        "automation/changed",
        Some(serde_json::json!({"subscriptionId":"sub-1","sessionId":"session-1"})),
    );
    let change = response::decode_automation_changed(&notification)
        .unwrap()
        .unwrap();
    assert_eq!(change.subscription_id, "sub-1");
    assert_eq!(change.change.session_id, "session-1");
    assert!(response::decode_message_queue_changed(&notification)
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn automation_changes_are_scoped_and_close_lagged_subscription() {
    let senders = Arc::new(Mutex::new(HashMap::new()));
    let (timeline_tx, _timeline_rx) = mpsc::channel(1);
    let (queue_tx, _queue_rx) = mpsc::channel(1);
    let (automation_tx, mut automation_rx) = mpsc::channel(1);
    senders.lock().await.insert(
        "sub-1".into(),
        SubscriptionStream {
            release: None,
            close: None,
            session_id: "session-1".into(),
            sender: timeline_tx,
            message_queue_sender: queue_tx,
            automation_sender: automation_tx,
        },
    );
    dispatch_automation_change(
        &senders,
        "sub-1",
        talos_types::AutomationChangedNotification {
            session_id: "other".into(),
        },
    )
    .await;
    assert!(automation_rx.try_recv().is_err());
    dispatch_automation_change(
        &senders,
        "sub-1",
        talos_types::AutomationChangedNotification {
            session_id: "session-1".into(),
        },
    )
    .await;
    assert_eq!(automation_rx.recv().await.unwrap().session_id, "session-1");
    for _ in 0..2 {
        dispatch_automation_change(
            &senders,
            "sub-1",
            talos_types::AutomationChangedNotification {
                session_id: "session-1".into(),
            },
        )
        .await;
    }
    assert!(senders.lock().await.is_empty());
}

#[tokio::test]
async fn product_http_preserves_typed_request_and_authenticated_computer_scope() {
    use axum::{routing::post, Json, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/v1/app/request",
        post(
            |headers: axum::http::HeaderMap,
             Json(params): Json<talos_app_protocol::requests::ClientRequestParams>| async move {
                assert_eq!(headers["authorization"], "Bearer private-token");
                assert_eq!(headers["x-talos-computer"], "computer-a");
                use talos_app_protocol::requests::ClientRequestParams;
                let data = match params {
                    ClientRequestParams::ModelList(_) => {
                        serde_json::json!({"source":"cloud-product"})
                    }
                    ClientRequestParams::SwarmBoardList(request) => {
                        assert_eq!(request.session_id, "source");
                        assert_eq!(request.task_id, "task");
                        assert_eq!(request.page.after_seq, Some(6));
                        serde_json::json!({"posts":[],"latestSeq":6,"hasMore":false})
                    }
                    _ => panic!("unexpected product request"),
                };
                Json(serde_json::json!({"status":"success","data":data}))
            },
        ),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut client = AppServerClient::connect_computer_http(
        &endpoint,
        "private-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();
    let value = client
        .request_value("model/list", ModelListRequest::default())
        .await
        .unwrap();
    assert_eq!(value["source"], "cloud-product");
    let page = client
        .list_swarm_board(crate::SwarmBoardListRequest {
            session_id: "source".into(),
            task_id: "task".into(),
            page: talos_types::swarm::BoardPageRequest {
                after_seq: Some(6),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    assert_eq!(page.latest_seq, 6);
    task.abort();
}

#[tokio::test]
async fn product_http_streams_timeline_without_importing_remote_session_state() {
    use axum::{routing::get, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let expected = timeline_event("event-remote", 1);
    let terminated = SubscriptionTerminatedEvent {
        reason: SubscriptionTerminatedReason::Lagged,
        message: "reconnect".into(),
        error: Some(talos_error::ApiError::new(
            talos_error::ErrorCode::ServiceUnavailable,
        )),
    };
    let body = format!(
        "event: timeline/agent\ndata: {}\n\nevent: subscription/terminated\ndata: {}\n\n",
        serde_json::to_string(&expected).unwrap(),
        serde_json::to_string(&terminated).unwrap()
    );
    let router = Router::new().route(
        "/v1/sessions/session-1/events",
        get(
            move |headers: axum::http::HeaderMap, uri: axum::http::Uri| {
                let body = body.clone();
                async move {
                    assert!(uri.query().unwrap().contains("close_on_terminal=false"));
                    assert_eq!(headers["x-talos-computer"], "computer-a");
                    ([("content-type", "text/event-stream")], body)
                }
            },
        ),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut client = AppServerClient::connect_computer_http(
        &endpoint,
        "token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();
    let mut stream = client
        .open_timeline_stream(SubscribeTimelineRequest {
            session_id: "session-1".into(),
            turn_id: None,
            since_event_id: None,
            replay_limit: Some(10),
            close_when_idle: Some(false),
            close_on_terminal: Some(false),
        })
        .await
        .unwrap();
    assert_eq!(stream.stream.recv().await.unwrap(), expected);
    assert_eq!(
        *stream.stream.recv_with_termination().await.unwrap_err(),
        terminated
    );
    client.shutdown().await.unwrap();
    task.abort();
}

#[tokio::test]
async fn desktop_grant_uses_central_media_api_with_the_selected_computer() {
    use axum::{routing::post, Json, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/v1/desktop/open",
        post(
            |headers: axum::http::HeaderMap,
             Json(params): Json<talos_types::DesktopOpenRequest>| async move {
                assert_eq!(headers["authorization"], "Bearer private-token");
                assert_eq!(params.node_id, "personal-computer");
                Json(serde_json::json!({"status":"success","data":{"ticket":"media-grant"}}))
            },
        ),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut client = AppServerClient::connect_computer_http(
        &endpoint,
        "private-token".into(),
        "personal-computer".into(),
        None,
    )
    .unwrap();
    let response = client
        .request_value(
            "desktop/open",
            talos_types::DesktopOpenRequest {
                node_id: talos_types::LOCAL_COMPUTER_ID.into(),
                target_id: "managed".into(),
                viewer_id: "viewer".into(),
                generation: "generation".into(),
                input_mode: talos_types::BrowserInputMode::ReadOnly,
                controller_id: None,
                input_epoch: None,
            },
        )
        .await
        .unwrap();
    assert_eq!(response["ticket"], "media-grant");
    task.abort();
}

struct BootstrapGate {
    ready: std::sync::atomic::AtomicBool,
    attempts: std::sync::atomic::AtomicUsize,
    bootstraps: std::sync::atomic::AtomicUsize,
    reject_bootstrap: bool,
    reject_retry: bool,
}

async fn fresh_product_server(
    reject_bootstrap: bool,
    reject_retry: bool,
) -> (String, Arc<BootstrapGate>, tokio::task::JoinHandle<()>) {
    use axum::{response::IntoResponse, Json, Router};
    use std::sync::atomic::Ordering;
    let gate = Arc::new(BootstrapGate {
        ready: false.into(),
        attempts: 0.into(),
        bootstraps: 0.into(),
        reject_bootstrap,
        reject_retry,
    });
    let state = gate.clone();
    let router = Router::new().fallback(move |method: axum::http::Method, uri: axum::http::Uri,
        headers: axum::http::HeaderMap, body: Bytes| {
        let state = state.clone();
        async move {
            assert_eq!(headers["authorization"], "Bearer private-token");
            let denied = || (axum::http::StatusCode::UNAUTHORIZED, Json(talos_types::ApiResponse::<Value>::error(
                talos_error::ApiError::new(talos_error::ErrorCode::Unauthenticated)))).into_response();
            if uri.path() == "/v1/user" {
                assert_eq!(method, axum::http::Method::GET);
                assert!(!headers.contains_key("x-talos-computer"));
                state.bootstraps.fetch_add(1, Ordering::SeqCst);
                if state.reject_bootstrap { return denied(); }
                state.ready.store(true, Ordering::SeqCst);
                return Json(talos_types::ApiResponse::success(talos_types::UserCurrentResponse {
                    user: talos_auth::UserDto { user_id: "account".into(), username: "account".into(), email: None,
                        role: Default::default(), r#type: Default::default(), disabled: false, created_at: 0, updated_at: 0 },
                })).into_response();
            }
            state.attempts.fetch_add(1, Ordering::SeqCst);
            assert_eq!(headers["x-talos-computer"], "computer-a");
            if !state.ready.load(Ordering::SeqCst) || state.reject_retry { return denied(); }
            match uri.path() {
                "/v1/app/request" => {
                    let params: talos_app_protocol::requests::ClientRequestParams = serde_json::from_slice(&body).unwrap();
                    assert!(matches!(params, talos_app_protocol::requests::ClientRequestParams::ModelList(ref request) if request.node_id.as_deref() == Some("computer-a")));
                    Json(serde_json::json!({"status":"success","data":{"source":"fresh-server"}})).into_response()
                }
                "/v1/sessions/session-1/events" => {
                    assert!(uri.query().unwrap().contains("limit=10"));
                    let event = timeline_event("fresh-server-event", 1);
                    ([("content-type", "text/event-stream")], format!("event: timeline/agent\ndata: {}\n\nevent: subscription/terminated\ndata: {{}}\n\n",serde_json::to_string(&event).unwrap())).into_response()
                }
                _ => panic!("unexpected product API {}", uri.path()),
            }
        }
    });
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    (endpoint, gate, task)
}

#[tokio::test]
async fn fresh_product_request_bootstraps_central_account_then_replays_the_same_scope() {
    let (endpoint, gate, task) = fresh_product_server(false, false).await;
    let mut client = AppServerClient::connect_computer_http(
        &endpoint,
        "private-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();
    let data = client
        .request_value("model/list", ModelListRequest::default())
        .await
        .unwrap();
    assert_eq!(data["source"], "fresh-server");
    assert_eq!(gate.bootstraps.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(gate.attempts.load(std::sync::atomic::Ordering::SeqCst), 2);
    task.abort();
}

#[tokio::test]
async fn fresh_timeline_bootstraps_without_losing_subscription_scope_or_events() {
    let (endpoint, gate, task) = fresh_product_server(false, false).await;
    let mut client = AppServerClient::connect_computer_http(
        &endpoint,
        "private-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();
    let mut stream = client
        .open_timeline_stream(SubscribeTimelineRequest {
            session_id: "session-1".into(),
            turn_id: None,
            since_event_id: None,
            replay_limit: Some(10),
            close_when_idle: Some(false),
            close_on_terminal: None,
        })
        .await
        .unwrap();
    assert_eq!(
        stream.stream.recv().await.unwrap(),
        timeline_event("fresh-server-event", 1)
    );
    assert_eq!(gate.bootstraps.load(std::sync::atomic::Ordering::SeqCst), 1);
    client.shutdown().await.unwrap();
    task.abort();
}

#[tokio::test]
async fn account_bootstrap_failure_or_second_unauthorized_response_never_loops() {
    for reject_bootstrap in [false, true] {
        let (endpoint, gate, task) = fresh_product_server(reject_bootstrap, true).await;
        let mut client = AppServerClient::connect_computer_http(
            &endpoint,
            "private-token".into(),
            "computer-a".into(),
            None,
        )
        .unwrap();
        assert!(client
            .request_value("model/list", ModelListRequest::default())
            .await
            .unwrap_err()
            .is_code(talos_error::ErrorCode::Unauthenticated));
        assert_eq!(gate.bootstraps.load(std::sync::atomic::Ordering::SeqCst), 1);
        assert_eq!(
            gate.attempts.load(std::sync::atomic::Ordering::SeqCst),
            if reject_bootstrap { 1 } else { 2 }
        );
        task.abort();
    }
}

#[tokio::test]
async fn product_http_agent_management_uses_selected_product_scope_and_rejects_mismatched_target() {
    use axum::{http::HeaderMap, routing::post, Json, Router};
    let router = Router::new().route(
        "/v1/app/request",
        post(|headers: HeaderMap, Json(params): Json<Value>| async move {
            assert_eq!(headers["authorization"], "Bearer private-token");
            assert_eq!(headers["x-talos-computer"], "personal-computer");
            Json(talos_types::ApiResponse::success(params))
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut client = AppServerClient::connect_computer_http(
        &endpoint,
        "private-token".into(),
        "personal-computer".into(),
        None,
    )
    .unwrap();
    let agent_ref = serde_json::json!({"nodeId":"personal-computer", "agentId":"reviewer"});
    let cases = [
        (
            "agentProvider/list",
            serde_json::json!({"nodeId":"personal-computer"}),
        ),
        (
            "agent/list",
            serde_json::json!({"nodeId":"personal-computer"}),
        ),
        ("agent/read", serde_json::json!({"agentRef":agent_ref})),
        (
            "agent/create",
            serde_json::json!({"agentRef":agent_ref,"name":"Reviewer","enabled":true,"description":"","providerKind":"kernel","avatar":{"type":"preset","shape":"orbit","color":"blue"}}),
        ),
        (
            "agent/update",
            serde_json::json!({"agentRef":agent_ref,"expectedDefinitionRevision":1,"name":"Renamed","enabled":true,"description":"","avatar":{"type":"preset","shape":"orbit","color":"blue"}}),
        ),
        (
            "agent/delete",
            serde_json::json!({"agentRef":agent_ref,"expectedDefinitionRevision":2}),
        ),
    ];
    for (method, params) in &cases {
        let expected = serde_json::to_value(
            talos_app_protocol::requests::ClientRequest::decode(method, Some(params.clone()))
                .unwrap()
                .params,
        )
        .unwrap();
        assert_eq!(
            client.request_value(method, params.clone()).await.unwrap(),
            expected
        );
    }

    // Omitted optional nodeId on agent/list binds to the selected product scope.
    let expected_list = serde_json::to_value(
        talos_app_protocol::requests::ClientRequest::decode(
            "agent/list",
            Some(serde_json::json!({"nodeId":"personal-computer"})),
        )
        .unwrap()
        .params,
    )
    .unwrap();
    assert_eq!(
        client
            .request_value("agent/list", serde_json::json!({}))
            .await
            .unwrap(),
        expected_list
    );

    // Explicit target mismatch against the selected product scope is rejected.
    let mut mismatched = AppServerClient::connect_computer_http(
        &endpoint,
        "private-token".into(),
        "different-selected-product".into(),
        None,
    )
    .unwrap();
    for (method, params) in cases {
        let error = mismatched.request_value(method, params).await.unwrap_err();
        assert!(
            error.is_code(talos_error::ErrorCode::PermissionDenied),
            "{method}: {error:?}"
        );
    }
    task.abort();
}

#[tokio::test]
async fn dropping_optional_changes_preserves_timeline_and_lag_closes_only_the_full_stream() {
    let senders = Arc::new(Mutex::new(HashMap::new()));
    let (tx, rx) = mpsc::channel(1);
    let (close, end) = oneshot::channel();
    let mut timeline = TimelineEventStream::with_termination(rx, end);
    senders.lock().await.insert(
        "sub".into(),
        SubscriptionStream {
            release: None,
            close: Some(close),
            sender: tx,
            session_id: "session-1".into(),
            message_queue_sender: mpsc::channel(1).0,
            automation_sender: mpsc::channel(1).0,
        },
    );
    dispatch_automation_change(
        &senders,
        "sub",
        talos_types::AutomationChangedNotification {
            session_id: "session-1".into(),
        },
    )
    .await;
    dispatch_message_queue_change(
        &senders,
        "sub",
        talos_types::MessageQueueChangedNotification {
            session_id: "session-1".into(),
            revision: 1,
        },
    )
    .await;
    dispatch_timeline_event(&senders, "sub", timeline_event("ev_1", 1)).await;
    dispatch_timeline_event(&senders, "sub", timeline_event("ev_2", 2)).await;
    assert_eq!(timeline.recv().await.unwrap().event_id, "ev_1");
    let close = timeline.recv_with_termination().await.unwrap_err();
    assert_eq!(close.reason, SubscriptionTerminatedReason::Lagged);
    assert_eq!(
        close.error.unwrap().code,
        talos_error::ErrorCode::ServiceUnavailable
    );
}

#[tokio::test]
async fn volatile_streams_release_only_the_lagged_or_dropped_subscription_in_its_original_scope() {
    let mut child = Command::new("cat")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let stdin = Arc::new(Mutex::new(child.stdin.take().unwrap()));
    let mut requests = BufReader::new(child.stdout.take().unwrap()).lines();
    let senders = Arc::new(Mutex::new(HashMap::new()));
    let mut receivers = Vec::new();
    for (id, target) in [
        ("primary", "a"),
        ("second", "a"),
        ("turn", "a"),
        ("remote", "b"),
    ] {
        let (tx, main) = mpsc::channel(1);
        let (queue_tx, queue) = mpsc::channel(1);
        let (auto_tx, automation) = mpsc::channel(1);
        let mut route = SubscriptionStream {
            release: None,
            close: None,
            sender: tx,
            session_id: "session-1".into(),
            message_queue_sender: queue_tx,
            automation_sender: auto_tx,
        };
        events::SubscriptionCleanup {
            stdin: Arc::downgrade(&stdin),
            actor_credentials: None,
            computer_id: Some(target.into()),
        }
        .monitor(&senders, id.into(), &mut route);
        senders.lock().await.insert(id.to_owned(), route);
        receivers.push((main, queue, automation));
    }
    let change = || talos_types::AutomationChangedNotification {
        session_id: "session-1".to_owned(),
    };
    for id in ["primary", "second"] {
        dispatch_automation_change(&senders, id, change()).await;
        dispatch_message_queue_change(
            &senders,
            id,
            talos_types::MessageQueueChangedNotification {
                session_id: "session-1".into(),
                revision: 7,
            },
        )
        .await;
    }
    for (i, (_, queue, automation)) in receivers.iter_mut().enumerate() {
        if i < 2 {
            assert_eq!(queue.try_recv().unwrap().revision, 7);
            assert_eq!(automation.try_recv().unwrap(), change());
        }
        assert!(queue.try_recv().is_err());
        assert!(automation.try_recv().is_err());
    }
    for _ in 0..2 {
        dispatch_automation_change(&senders, "primary", change()).await;
    }
    for (id, target) in [("primary", "a"), ("remote", "b")] {
        if id == "remote" {
            let (main, _queue, _automation) = receivers.pop().unwrap();
            drop(main);
        }
        let line = tokio::time::timeout(Duration::from_secs(3), requests.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let release: JsonRpcRequest = serde_json::from_str(&line).unwrap();
        assert_eq!(release.method, "event/unsubscribe");
        assert_eq!(release.computer_id.as_deref(), Some(target));
        assert_eq!(release.params.unwrap()["subscriptionId"], id);
    }
    let mut routes = senders.lock().await;
    assert_eq!(routes.len(), 2);
    assert!(routes.contains_key("second") && routes.contains_key("turn"));
    routes.clear();
    drop(routes);
    drop(stdin);
    assert!(requests.next_line().await.unwrap().is_none());
    child.wait().await.unwrap();
}
