//! Client delivery acceptance through the real embedded runtime, drain and history projection.
use super::*;
use std::time::Duration;
use talos_types::{
    AgentUserContent, AgentUserInput, SessionDeliveryAuthor, SessionDeliveryStatus,
    SessionDeliveryTriggerSource, SessionHistoryRequest, SessionSendInput, SessionSendRequest,
    StartTurnRequest, UserPermissionMode,
};

// Exact pre-delivery history shape, including its strict unknown-field policy.
#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyHistoryTurn {
    automation_input: Option<talos_types::AutomationInputOrigin>,
    identity: talos_types::AgentTurnRef,
    result: talos_agent_api::AgentRunResult,
    preceding_notices: Vec<talos_agent_api::TimelineEvent>,
    notices: Vec<talos_agent_api::TimelineEvent>,
    completed_event_seq: i64,
    completed_at: i64,
}

#[derive(serde::Deserialize, serde::Serialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct LegacyHistoryPage {
    data: Vec<LegacyHistoryTurn>,
    next_cursor: Option<String>,
    last_stable_event_id: Option<String>,
}

async fn wait_for_turns(runtime: &TalosApplicationRuntime, session_id: &str, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            if runtime
                .worker
                .as_ref()
                .unwrap()
                .execution_store()
                .terminal_events(session_id, None, 20)
                .await
                .unwrap()
                .len()
                == count
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("embedded drain must complete exactly the expected Turns");
}

async fn history(
    runtime: &TalosApplicationRuntime,
    session_id: &str,
) -> talos_agent_api::SessionHistoryResponse {
    runtime
        .service
        .get_session_history(
            &talos_auth::Actor::auth_disabled(),
            SessionHistoryRequest {
                include_delivery_input: true,
                session_id: session_id.into(),
                sort: None,
                cursor: None,
                limit: None,
            },
        )
        .await
        .unwrap()
}

#[tokio::test]
async fn session_send_text_forward_replay_and_authorized_history() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let model = axum::Router::new().route("/v1/chat/completions", axum::routing::post(|_body: axum::body::Bytes| async {
        let chunks = [
            serde_json::json!({"id":"reply","choices":[{"index":0,"delta":{"role":"assistant","content":"Immutable findings"},"finish_reason":null}]}),
            serde_json::json!({"id":"reply","choices":[{"index":0,"delta":{},"finish_reason":"stop"}]}),
        ];
        let mut body = chunks.iter().map(|chunk| format!("data: {chunk}\n\n")).collect::<String>();
        body.push_str("data: [DONE]\n\n");
        ([("content-type", "text/event-stream")], body)
    }));
    let server = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let mut config = super::queue_tests::isolated_config(home.path());
    config.gateway.auth = false;
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    config.llm = serde_json::from_value(serde_json::json!({
        "provider":"send-test", "model":"mock-model", "custom_providers": {
            "send-test": {"name":"Send test", "protocol":"chat", "base_url":endpoint,
                "models":[{"id":"mock-model"}]}
        }
    }))
    .unwrap();
    crate::tests::persist_fixture_config(&config);
    let runtime = build_application_runtime_with_policy(
        config,
        Some(&super::queue_tests::migrations_dir()),
        crate::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Desktop,
            scan_scope: agent_protocol::SessionScanScope::All,
        },
        crate::LocalProduct::AppServer,
        Default::default(),
    )
    .await
    .unwrap();
    let actor = talos_auth::Actor::auth_disabled();
    for session_id in ["source", "target", "third"] {
        runtime
            .gateway
            .start_turn(
                &actor,
                talos_types::talos::SessionSource::http(),
                StartTurnRequest {
                    agent_id: None,
                    git_placement: None,
                    node_id: None,
                    session_id: session_id.into(),
                    input: AgentUserInput {
                        content: vec![AgentUserContent::Text {
                            text: "Seed".into(),
                        }],
                    },
                    model_selection: None,
                    user_permission_mode: Some(UserPermissionMode::FullAccess),
                    project_id: None,
                    current_directory: None,
                    client_request_id: Some(format!("seed-{session_id}")),
                },
                None,
            )
            .await
            .unwrap();
        wait_for_turns(&runtime, session_id, 1).await;
    }
    let source_history = history(&runtime, "source").await;
    let source_turn = source_history.data[0].identity.clone();
    let talos_agent_api::AgentRunResult::Completed(source_output) = &source_history.data[0].result
    else {
        panic!("seed must succeed")
    };
    let source_message = source_output
        .messages
        .iter()
        .find(|message| message.role == talos_agent_api::AgentMessageRole::Agent)
        .unwrap()
        .message_id
        .clone();
    for input in [
        SessionSendInput::Text { text: "  ".into() },
        SessionSendInput::Forward {
            turn: source_turn.clone(),
            message_id: "missing".into(),
        },
    ] {
        let invalid = SessionSendRequest {
            client_request_id: "invalid".into(),
            session_id: "target".into(),
            input,
        };
        assert!(runtime
            .gateway
            .send_session_message(&actor, invalid)
            .await
            .is_err());
    }
    let text_request = SessionSendRequest {
        client_request_id: "text".into(),
        session_id: "target".into(),
        input: SessionSendInput::Text {
            text: "Please review".into(),
        },
    };
    let receipt = runtime
        .gateway
        .send_session_message(&actor, text_request.clone())
        .await
        .unwrap();
    assert_eq!(receipt.status, SessionDeliveryStatus::Pending);
    assert_ne!(receipt.delivery_id, receipt.message_id);
    wait_for_turns(&runtime, "target", 2).await;
    let replay = runtime
        .gateway
        .send_session_message(&actor, text_request.clone())
        .await
        .unwrap();
    assert_eq!(receipt.delivery_id, replay.delivery_id);
    assert_eq!(receipt.message_id, replay.message_id);
    assert!(matches!(
        replay.status,
        SessionDeliveryStatus::Admitted { .. }
    ));
    let mut changed = text_request;
    changed.input = SessionSendInput::Text {
        text: "Changed".into(),
    };
    assert!(runtime
        .gateway
        .send_session_message(&actor, changed)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::IdempotencyConflict));
    let forward = SessionSendRequest {
        client_request_id: "forward".into(),
        session_id: "target".into(),
        input: SessionSendInput::Forward {
            turn: source_turn.clone(),
            message_id: source_message.clone(),
        },
    };
    let forwarded = runtime
        .gateway
        .send_session_message(&actor, forward.clone())
        .await
        .unwrap();
    assert_eq!(forwarded.status, SessionDeliveryStatus::Pending);
    assert_eq!(forwarded.message_id, source_message);
    wait_for_turns(&runtime, "target", 3).await;
    let replay = runtime
        .gateway
        .send_session_message(&actor, forward.clone())
        .await
        .unwrap();
    assert_eq!(replay.delivery_id, forwarded.delivery_id);
    assert!(matches!(
        replay.status,
        SessionDeliveryStatus::Admitted { .. }
    ));
    let target_history = history(&runtime, "target").await;
    let legacy_request: SessionHistoryRequest = serde_json::from_value(serde_json::json!({
        "sessionId": "target", "cursor": null, "limit": null,
    }))
    .unwrap();
    assert!(!legacy_request.include_delivery_input);
    let legacy_page = runtime
        .service
        .get_session_history(&actor, legacy_request)
        .await
        .unwrap();
    assert!(legacy_page
        .data
        .iter()
        .all(|turn| turn.delivery_input.is_none()));
    let wire = serde_json::to_value(&legacy_page).unwrap();
    let decoded: LegacyHistoryPage = serde_json::from_value(wire.clone()).unwrap();
    assert_eq!(decoded.data.len(), 3);
    assert_eq!(serde_json::to_value(decoded).unwrap(), wire);
    assert!(serde_json::from_value::<LegacyHistoryPage>(
        serde_json::to_value(&target_history).unwrap()
    )
    .is_err());
    assert_eq!(target_history.data.len(), 3);
    assert_eq!(
        replay.status,
        SessionDeliveryStatus::Admitted {
            turn: target_history.data[2].identity.clone()
        }
    );
    assert!(target_history.data[0].delivery_input.is_none());
    let direct = target_history.data[1].delivery_input.as_ref().unwrap();
    assert_eq!(direct.delivery_id, receipt.delivery_id);
    assert_eq!(
        direct.message_id.as_deref(),
        Some(receipt.message_id.as_str())
    );
    assert_eq!(
        direct.author,
        Some(SessionDeliveryAuthor::User {
            user_id: actor.user_id.clone()
        })
    );
    assert!(direct.source_turn.is_none());
    let attribution = target_history.data[2].delivery_input.as_ref().unwrap();
    assert_eq!(attribution.delivery_id, forwarded.delivery_id);
    assert_eq!(attribution.source_turn, Some(source_turn));
    assert_eq!(attribution.message_id, Some(source_message));
    assert!(matches!(
        attribution.author,
        Some(SessionDeliveryAuthor::Agent { .. })
    ));
    assert_eq!(
        attribution.trigger_source,
        Some(SessionDeliveryTriggerSource::User {
            user_id: actor.user_id.clone()
        })
    );
    let onward_request = SessionSendRequest {
        client_request_id: "onward".into(),
        session_id: "third".into(),
        input: SessionSendInput::Forward {
            turn: target_history.data[2].identity.clone(),
            message_id: forwarded.delivery_id.clone(),
        },
    };
    let onward = runtime
        .gateway
        .send_session_message(&actor, onward_request.clone())
        .await
        .unwrap();
    assert_eq!(onward.message_id, forwarded.message_id);
    wait_for_turns(&runtime, "third", 2).await;
    let third_history = history(&runtime, "third").await;
    let third_input = third_history.data[1].delivery_input.as_ref().unwrap();
    assert_eq!(third_input.message_id, attribution.message_id);
    assert_eq!(third_input.author, attribution.author);
    assert_eq!(
        third_input.source_turn,
        Some(target_history.data[2].identity.clone())
    );
    runtime
        .service
        .clear_session(&actor, "source")
        .await
        .unwrap();
    let redacted = history(&runtime, "target").await;
    let redacted = redacted.data[2].delivery_input.as_ref().unwrap();
    assert_eq!(redacted.delivery_id, forwarded.delivery_id);
    assert_eq!(redacted.trigger_source, attribution.trigger_source);
    assert!(redacted.source_turn.is_none());
    assert!(redacted.message_id.is_none());
    assert!(redacted.author.is_none());
    let third_redacted = history(&runtime, "third").await;
    let third_redacted = third_redacted.data[1].delivery_input.as_ref().unwrap();
    assert_eq!(third_redacted.delivery_id, onward.delivery_id);
    assert_eq!(third_redacted.trigger_source, third_input.trigger_source);
    assert!(third_redacted.message_id.is_none());
    assert!(third_redacted.author.is_none());
    assert!(third_redacted.source_turn.is_none());
    // A fresh request cannot re-forward B's retained wrapper after original A was cleared.
    let mut stale_onward = onward_request;
    stale_onward.client_request_id = "onward-after-clear".into();
    assert!(runtime
        .gateway
        .send_session_message(&actor, stale_onward)
        .await
        .is_err());
    let cleared_replay = runtime
        .gateway
        .send_session_message(&actor, forward.clone())
        .await
        .unwrap();
    assert_eq!(cleared_replay, replay);
    runtime
        .service
        .delete_session(&actor, "source")
        .await
        .unwrap();
    assert!(runtime
        .gateway
        .send_session_message(&actor, forward)
        .await
        .is_err());
    let deleted_history = history(&runtime, "target").await;
    assert_eq!(
        deleted_history.data[2].delivery_input.as_ref(),
        Some(redacted)
    );
    wait_for_turns(&runtime, "target", 3).await;
    let forked = runtime
        .gateway
        .fork_session(
            &actor,
            talos_types::SessionForkRequest {
                session_id: "target".into(),
                at_turn_id: target_history.data[2].identity.turn_id.clone(),
                request_id: "fork-deliveries".into(),
            },
        )
        .await
        .unwrap();
    let fork_history = history(&runtime, &forked.id).await;
    assert_eq!(
        fork_history.data[1].delivery_input,
        target_history.data[1].delivery_input
    );
    runtime
        .service
        .delete_session(&actor, "target")
        .await
        .unwrap();
    let restricted_fork = history(&runtime, &forked.id).await;
    for turn in &restricted_fork.data[1..] {
        let attribution = turn.delivery_input.as_ref().unwrap();
        assert!(attribution.trigger_source.is_none());
        assert!(attribution.message_id.is_none());
        assert!(attribution.author.is_none());
        assert!(attribution.source_turn.is_none());
    }
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
    server.abort();
}
