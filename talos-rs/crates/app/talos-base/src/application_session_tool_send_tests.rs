//! Exercise the real Kernel, Harness journal, generic approval and Worker delivery boundary.
use super::*;
use std::time::Duration;
use talos_agent_api::{
    AgentEventPayload, AgentMessageBlockContent, AgentPendingInput, AgentTurnRef, SubmitTurnInput,
    SubmitTurnInputRequest,
};
use talos_types::{
    AgentUserContent, AgentUserInput, SandboxApprovalDecision, SandboxApprovalPresentation,
    SessionSendInput, StartTurnRequest, UserActionParams, UserActionResponse, UserPermissionMode,
};

async fn settled(runtime: &TalosApplicationRuntime, session: &str, count: usize) {
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            if runtime
                .worker
                .as_ref()
                .unwrap()
                .execution_store()
                .terminal_events(session, None, 20)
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
    .expect("expected Turns must settle");
}

#[tokio::test]
async fn kernel_session_send_commits_call_suspends_and_resumes_through_user_action() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let delivered_calls = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let model = axum::Router::new().route("/v1/chat/completions", axum::routing::post(|axum::extract::State(count): axum::extract::State<Arc<std::sync::atomic::AtomicUsize>>, axum::Json(body): axum::Json<serde_json::Value>| async move {
        let messages = body["messages"].as_array().unwrap();
        if messages.iter().any(|m| m["role"] == "user" && m["content"].to_string().contains("Exact approved message")) {
            count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
        let send = messages.iter().any(|m| m["role"] == "user" && m["content"].to_string().contains("SEND_EXACTLY_ONCE"))
            && !messages.iter().any(|m| m["role"] == "tool");
        let delta = if send {
            serde_json::json!({"role":"assistant", "tool_calls":[{"index":0,"id":"session-send-call","type":"function","function":{"name":"session","arguments":"{\"action\":\"send\",\"sessionId\":\"target\",\"input\":{\"type\":\"text\",\"text\":\"Exact approved message\"}}"}}]})
        } else { serde_json::json!({"role":"assistant","content":"Done"}) };
        let chunks = [serde_json::json!({"id":"reply","choices":[{"index":0,"delta":delta,"finish_reason":null}]}),
            serde_json::json!({"id":"reply","choices":[{"index":0,"delta":{},"finish_reason":if send {"tool_calls"} else {"stop"}}]})];
        let mut stream = chunks.iter().map(|chunk| format!("data: {chunk}\n\n")).collect::<String>();
        stream.push_str("data: [DONE]\n\n");
        ([("content-type", "text/event-stream")], stream)
    })).with_state(delivered_calls.clone());
    let upstream = tokio::spawn(async move { axum::serve(listener, model).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let mut config = super::queue_tests::isolated_config(home.path());
    config.gateway.auth = false;
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    config.llm = serde_json::from_value(serde_json::json!({"provider":"tool-send-test","model":"mock-model","custom_providers":{
        "tool-send-test":{"name":"Tool send test","protocol":"chat","base_url":endpoint,"models":[{"id":"mock-model"}]}
    }})).unwrap();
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
    let mut caller_turn = None;
    for (session, text, mode) in [
        ("target", "Seed", UserPermissionMode::FullAccess),
        (
            "caller",
            "SEND_EXACTLY_ONCE",
            UserPermissionMode::AskForApproval,
        ),
    ] {
        let started = runtime
            .gateway
            .start_turn(
                &actor,
                talos_types::talos::SessionSource::http(),
                StartTurnRequest {
                    agent_id: None,
                    git_placement: None,
                    node_id: None,
                    session_id: session.into(),
                    input: AgentUserInput {
                        content: vec![AgentUserContent::Text { text: text.into() }],
                    },
                    model_selection: None,
                    user_permission_mode: Some(mode),
                    project_id: None,
                    current_directory: None,
                    client_request_id: Some(format!("start-{session}")),
                },
                None,
            )
            .await
            .unwrap();
        if session == "target" {
            settled(&runtime, session, 1).await;
        } else {
            caller_turn = Some(AgentTurnRef::new(session, started.turn_id));
        }
    }
    let identity = caller_turn.unwrap();
    let store = runtime.worker.as_ref().unwrap().execution_store();
    let events = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let events = store.turn_events(&identity).await.unwrap();
            if events
                .iter()
                .any(|e| matches!(e.payload, AgentEventPayload::WaitingForInput(_)))
            {
                break events;
            }
            assert!(
                !events.iter().any(|e| matches!(
                    e.payload,
                    AgentEventPayload::TurnFailed(_) | AgentEventPayload::TurnCompleted(_)
                )),
                "caller ended before confirmation: {events:?}"
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("real Tool dispatch must suspend for confirmation");
    let (waiting_sequence, action) = events
        .iter()
        .find_map(|event| match &event.payload {
            AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction { action }) => {
                Some((event.sequence, action.clone()))
            }
            _ => None,
        })
        .unwrap();
    assert!(events.iter().any(|event| event.sequence < waiting_sequence && matches!(&event.payload,
        AgentEventPayload::MessageBlockStarted(start) if matches!(&start.block.content,
            AgentMessageBlockContent::ToolCall(call) if call.call_id == "session-send-call" && call.name == "session"
                && call.arguments == talos_agent_api::AgentToolCallArguments::Complete {
                    value: serde_json::json!({"action":"send","sessionId":"target","input":{"type":"text","text":"Exact approved message"}}).into()
                }))));
    let UserActionParams::SandboxApproval(params) = &action.params else {
        panic!("expected generic typed approval")
    };
    assert_eq!(
        params.presentation,
        SandboxApprovalPresentation::SessionSend {
            session_id: "target".into(),
            input: SessionSendInput::Text {
                text: "Exact approved message".into()
            },
        }
    );
    assert!(store
        .pending_deliveries_for_target("target", &actor.user_id)
        .await
        .unwrap()
        .is_empty());
    let forged = SubmitTurnInputRequest {
        identity: identity.clone(),
        input: SubmitTurnInput::UserActionResponse {
            action_id: action.action_id.clone(),
            response: UserActionResponse::Question(talos_types::QuestionAnswer::FreeForm {
                text: "Approve the send".into(),
            }),
        },
        client_request_id: Some("free-text-is-not-approval".into()),
    };
    assert!(runtime
        .service
        .submit_turn_input(&actor, forged)
        .await
        .is_err());
    let response = SubmitTurnInputRequest {
        identity: identity.clone(),
        input: SubmitTurnInput::UserActionResponse {
            action_id: action.action_id,
            response: UserActionResponse::SandboxApproval(SandboxApprovalDecision::AllowOnce),
        },
        client_request_id: Some("approve-exact-send".into()),
    };
    let first = runtime
        .service
        .submit_turn_input(&actor, response.clone())
        .await
        .unwrap();
    let replay = runtime
        .service
        .submit_turn_input(&actor, response)
        .await
        .unwrap();
    assert_eq!(first, replay);
    settled(&runtime, "caller", 1).await;
    settled(&runtime, "target", 2).await;
    let events = store.turn_events(&identity).await.unwrap();
    assert!(events.iter().any(|event| matches!(&event.payload, AgentEventPayload::MessageCompleted(message)
        if message.blocks.iter().any(|block| matches!(&block.content, AgentMessageBlockContent::ToolResult(result)
            if result.call_id == "session-send-call" && !result.is_error)))));
    assert_eq!(delivered_calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    runtime.shutdown().await.unwrap();
    upstream.abort();
}
