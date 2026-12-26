use super::*;
use axum::{
    extract::{
        ws::{Message, WebSocketUpgrade},
        Query,
    },
    routing::{get, post},
    Json, Router,
};
use serde_json::json;
use std::{collections::HashMap, sync::Arc};
use talos_app_protocol::requests::{ClientMethod, ClientRequest, ClientRequestParams};
use talos_app_server::{AppServerApplication, DesktopHostBridge, DesktopHostEvent};
use talos_service::Actor;
use talos_types::{BrowserInputMode, DesktopOpenRequest, DesktopStreamOpen, DesktopViewGrant};

#[tokio::test]
async fn remote_desktop_grant_preserves_its_binding_and_opens_at_its_issuing_server() {
    let grant = DesktopViewGrant {
        ticket: "server-issued-ticket".into(),
        stream_id: uuid::Uuid::new_v4().to_string(),
        viewer_id: uuid::Uuid::new_v4().to_string(),
        generation: uuid::Uuid::new_v4().to_string(),
        input_mode: BrowserInputMode::ReadOnly,
        controller_id: None,
        input_epoch: None,
        expires_at: chrono::Utc::now().timestamp() + 60,
    };
    let issued = grant.clone();
    let stream_id = grant.stream_id.clone();
    let router = Router::new()
        .route(
            "/v1/desktop/open",
            post(move || {
                let grant = issued.clone();
                async move { Json(talos_types::ApiResponse::success(grant)) }
            }),
        )
        .route(
            "/v1/desktop/stream",
            get(
                move |Query(query): Query<HashMap<String, String>>, ws: WebSocketUpgrade| {
                    assert_eq!(query.get("streamId"), Some(&stream_id));
                    async move {
                        ws.on_upgrade(|mut socket| async move {
                let Some(Ok(Message::Text(credentials))) = socket.recv().await else {
                    panic!("Server must receive stream credentials");
                };
                assert_eq!(serde_json::from_str::<serde_json::Value>(&credentials).unwrap(),
                    json!({"ticket":"server-issued-ticket", "accessToken":"owner-token"}));
                socket.send(Message::Binary(b"RFB 003.008\n".to_vec())).await.unwrap();
                let _ = socket.recv().await;
            })
                    }
                },
            ),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (workspace, runtime) = remote_runtime(endpoint, "remote-desktop-grant").await;
    let bridge = DesktopHostBridge::new();
    bridge.activate();
    let mut frames = bridge.take_receiver().unwrap();
    let app = remote_app(&runtime, bridge.clone());
    let actor = Actor::regular("owner").with_access_token("owner-token");
    let response = app
        .dispatch(
            &actor,
            ClientRequest {
                computer_id: None,
                method: ClientMethod::DesktopOpen,
                params: ClientRequestParams::DesktopOpen(DesktopOpenRequest {
                    node_id: "remote-computer".into(),
                    target_id: "managed".into(),
                    viewer_id: grant.viewer_id.clone(),
                    generation: grant.generation.clone(),
                    input_mode: grant.input_mode,
                    controller_id: grant.controller_id.clone(),
                    input_epoch: grant.input_epoch,
                }),
            },
        )
        .await
        .unwrap();
    let received: DesktopViewGrant = serde_json::from_value(response.body).unwrap();
    let mut expected = grant;
    expected.ticket = format!("{}{}", crate::desktop_cloud::SERVER_TICKET, expected.ticket);
    assert_eq!(received, expected);
    app.dispatch(
        &actor,
        ClientRequest {
            computer_id: None,
            method: ClientMethod::DesktopStreamOpen,
            params: ClientRequestParams::DesktopStreamOpen(DesktopStreamOpen {
                stream_id: received.stream_id.clone(),
                ticket: received.ticket,
            }),
        },
    )
    .await
    .unwrap();
    let Some(DesktopHostEvent::Media { id, frame }) =
        tokio::time::timeout(Duration::from_secs(3), frames.recv())
            .await
            .unwrap()
    else {
        panic!("Remote Server must deliver desktop media");
    };
    assert_eq!(frame.stream_id, expected.stream_id);
    assert_eq!(frame.data_base64.as_deref(), Some("UkZCIDAwMy4wMDgK"));
    bridge.complete(&id, Ok(json!({"kind":"done"})));
    app.close_connection();
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    server.abort();
    fs::remove_dir_all(workspace).unwrap();
}

async fn remote_runtime(
    endpoint: String,
    name: &str,
) -> (std::path::PathBuf, crate::TalosApplicationRuntime) {
    let mut config = Config::default();
    let workspace = isolate_runtime_workspace(&mut config, name);
    config.gateway.auth = false;
    config.storage.connection_string = ":memory:".into();
    config.llm.anthropic.models = vec![provider_model(&config.llm.model)];
    fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    config.save(config.source_path().to_str().unwrap()).unwrap();
    let mut runtime = build_application_runtime_with_migration_dir(config, &test_migrations_dir())
        .await
        .unwrap();
    // Registration keeps its TLS endpoint; this test only serves the product API.
    runtime.config.connections.base_url = endpoint;
    (workspace, runtime)
}

fn remote_app(
    runtime: &crate::TalosApplicationRuntime,
    bridge: Arc<DesktopHostBridge>,
) -> crate::desktop_application::DesktopApplication {
    crate::desktop_application::DesktopApplication::new(
        runtime,
        "Viewer".into(),
        Arc::new(talos_app_server::TalosApplicationAdapter::new(
            runtime.gateway.clone(),
            20,
        )),
        bridge,
    )
}

#[tokio::test]
async fn remote_desktop_preserves_order_backpressure_and_all_timeline_terminations() {
    use talos_gateway::{
        TimelineSubscriptionCloseReason as Reason, TimelineSubscriptionClosed,
        TimelineSubscriptionMessage as Message,
    };

    fn termination(reason: Reason) -> TimelineSubscriptionClosed {
        TimelineSubscriptionClosed {
            reason,
            message: "remote subscription ended".into(),
            error: Some(talos_error::ApiError::new(
                talos_error::ErrorCode::ServiceUnavailable,
            )),
        }
    }
    let router = Router::new().route(
        "/v1/sessions/:id/events",
        get(
            |axum::extract::Path(id): axum::extract::Path<String>,
             headers: axum::http::HeaderMap| async move {
                assert_eq!(headers["x-talos-computer"], "remote-computer");
                let mut body = format!(
                    "event: session/activeTurnChanged\ndata: {}\n\n",
                    json!({
                        "sessionId": id, "state": {"activeTurn":null,"latestEventId":null}
                    })
                );
                // Fill the Desktop bridge before consuming; no invalidation can overtake a close.
                for revision in 1..=257 {
                    body.push_str(&format!(
                        "event: messageQueue/changed\ndata: {}\n\n",
                        json!({"sessionId":id,"revision":revision})
                    ));
                }
                body.push_str(&format!(
                    "event: automation/changed\ndata: {}\n\n",
                    json!({"sessionId":id})
                ));
                if id != "eof" {
                    let reason = serde_json::from_value(json!(id)).unwrap();
                    body.push_str(&format!(
                        "event: subscription/terminated\ndata: {}\n\n",
                        serde_json::to_string(&termination(reason)).unwrap()
                    ));
                }
                ([("content-type", "text/event-stream")], body)
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let (workspace, runtime) = remote_runtime(endpoint, "remote-timeline").await;
    let app = remote_app(&runtime, DesktopHostBridge::new());
    let actor = Actor::regular("owner").with_access_token("owner-token");
    for (id, reason) in [
        ("completed", Some(Reason::Completed)),
        ("interrupted", Some(Reason::Interrupted)),
        ("server_shutdown", Some(Reason::ServerShutdown)),
        ("session_deleted", Some(Reason::SessionDeleted)),
        ("lagged", Some(Reason::Lagged)),
        ("slow_consumer", Some(Reason::SlowConsumer)),
        ("eof", None),
    ] {
        let request = talos_types::SubscribeTimelineRequest {
            session_id: id.into(),
            turn_id: None,
            since_event_id: None,
            replay_limit: None,
            close_when_idle: Some(false),
            close_on_terminal: Some(false),
        };
        let mut events = app
            .subscribe_scoped_timeline_events(&actor, request, Some("remote-computer".into()))
            .await
            .unwrap()
            .events;
        tokio::time::timeout(Duration::from_secs(5), async {
            while events.len() < 256 {
                assert!(!events.is_closed());
                tokio::task::yield_now().await;
            }
            assert!(matches!(events.recv().await,Some(Message::ActiveTurnChanged(change)) if change.session_id == id));
            for revision in 1..=257 {
                assert!(matches!(events.recv().await,Some(Message::MessageQueueChanged(change)) if change.session_id == id && change.revision == revision));
            }
            assert!(matches!(events.recv().await,Some(Message::AutomationChanged(change)) if change.session_id == id));
            let Some(Message::Closed(closed)) = events.recv().await else { panic!("missing remote termination") };
            if let Some(reason) = reason {
                assert_eq!(*closed, termination(reason));
            } else {
                assert_eq!(closed.reason,Reason::Interrupted);
                assert_eq!(closed.error.unwrap().code,talos_error::ErrorCode::ServiceUnavailable);
            }
            assert!(events.recv().await.is_none());
        }).await.unwrap();
    }
    app.close_connection();
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    server.abort();
    fs::remove_dir_all(workspace).unwrap();
}

#[tokio::test]
async fn desktop_browser_open_local_never_forwards_remote_or_mismatched_targets() {
    use talos_error::{BrowserCapabilityOperation, BrowserCapabilityReason, ErrorLocalization};
    use talos_types::{BrowserOperation, BrowserRequest, LOCAL_COMPUTER_ID};

    let (workspace, runtime) = remote_runtime("http://127.0.0.1:1".into(), "local-browser").await;
    let app = remote_app(&runtime, DesktopHostBridge::new());
    let actor = Actor::regular("owner");
    for (computer, node) in [
        (Some("other"), Some(LOCAL_COMPUTER_ID)),
        (None, Some("other")),
        (None, None),
    ] {
        let request = ClientRequest {
            computer_id: computer.map(String::from),
            method: ClientMethod::Browser,
            params: ClientRequestParams::Browser(BrowserRequest {
                node_id: node.map(String::from),
                operation: BrowserOperation::OpenLocal,
            }),
        };
        let error = app
            .dispatch(&actor, request)
            .await
            .err()
            .expect("private local Browser operation");
        assert!(matches!(
            error.localization,
            Some(ErrorLocalization::BrowserCapabilityUnavailable {
                operation: BrowserCapabilityOperation::OpenLocal,
                reason: BrowserCapabilityReason::ClientMismatch,
            })
        ));
    }
    let error = runtime
        .gateway
        .browser(
            &actor,
            BrowserRequest {
                node_id: Some(LOCAL_COMPUTER_ID.into()),
                operation: BrowserOperation::OpenLocal,
            },
        )
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    fs::remove_dir_all(workspace).unwrap();
}

/// Exercise the Desktop client against a second product's actual Relay and HTTP router.
#[cfg(all(feature = "server", feature = "relay-client"))]
pub(super) async fn assert_remote_browser_control(endpoint: &str, node: &str) {
    use talos_types::{
        BrowserControlOwner, BrowserDisplayCapability, BrowserOperation, BrowserRequest,
        BrowserSnapshot,
    };

    let (workspace, runtime) = remote_runtime(endpoint.into(), "browser-remote-controller").await;
    let app = remote_app(&runtime, DesktopHostBridge::new());
    let actor = Actor::regular("alice").with_access_token("alice-token");
    let operate = |operation| {
        let request = ClientRequest {
            computer_id: Some(node.to_owned()),
            method: ClientMethod::Browser,
            params: ClientRequestParams::Browser(BrowserRequest {
                node_id: Some(node.to_owned()),
                operation,
            }),
        };
        app.dispatch(&actor, request)
    };
    let read: BrowserSnapshot =
        serde_json::from_value(operate(BrowserOperation::Read).await.unwrap().body).unwrap();
    assert!(matches!(
        read.display,
        BrowserDisplayCapability::DockerDesktop { .. }
    ));
    let handover: BrowserSnapshot = serde_json::from_value(
        operate(BrowserOperation::TakeControl {
            expected_revision: read.control.revision,
        })
        .await
        .unwrap()
        .body,
    )
    .unwrap();
    let BrowserControlOwner::HandingOver { controller_id } = handover.control.owner else {
        panic!("the remote display must reserve human control");
    };
    let released: BrowserSnapshot = serde_json::from_value(
        operate(BrowserOperation::ReleaseControl {
            controller_id,
            expected_revision: handover.control.revision,
        })
        .await
        .unwrap()
        .body,
    )
    .unwrap();
    assert_eq!(released.control.owner, BrowserControlOwner::Idle);
    assert!(released.control.revision > handover.control.revision);
    assert!(operate(BrowserOperation::OpenLocal).await.is_err());
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    fs::remove_dir_all(workspace).unwrap();
}
