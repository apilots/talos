use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentMessageBlockContent, AgentMessageRole,
    AgentReasoning, AgentToolCall, AgentToolCallArguments, AgentToolResult, AgentTurnRef,
};
use talos_types::{AgentUserContent, SessionTreeIdentity};

use super::*;

#[tokio::test]
async fn distinct_forwards_preserve_original_author_and_message_id_without_private_content() {
    let (_dir, store) = open_store().await;

    let source_ctx = session_ctx("source", "alice", "ws-1", "agent-source");
    let caller_ctx = session_ctx("caller", "alice", "ws-2", "agent-caller");
    let target_ctx = session_ctx("target", "alice", "ws-3", "agent-target");

    seed_run(
        &store,
        &source_ctx,
        "t-src",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    seed_run(
        &store,
        &caller_ctx,
        "t-call",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    seed_run(
        &store,
        &target_ctx,
        "t-tgt",
        SessionTreeIdentity::Primary,
        true,
    )
    .await;

    let user_msg = make_message(
        "t-src",
        "msg-user-1",
        AgentMessageRole::User,
        vec![AgentMessageBlockContent::UserContent(
            AgentUserContent::Text {
                text: "user prompt".into(),
            },
        )],
    );
    let agent_msg = make_message(
        "t-src",
        "msg-agent-1",
        AgentMessageRole::Agent,
        vec![
            AgentMessageBlockContent::Reasoning(AgentReasoning {
                text: "SECRET_REASONING".into(),
            }),
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::Pending,
                text: "SECRET_PENDING".into(),
            }),
            AgentMessageBlockContent::ToolCall(AgentToolCall {
                call_id: "tc-1".into(),
                name: "bash".into(),
                arguments: AgentToolCallArguments::Complete {
                    value: serde_json::json!({"cmd": "SECRET_CMD"}).into(),
                },
                progress: vec![],
            }),
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::Commentary,
                text: "Visible note. ".into(),
            }),
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::FinalAnswer,
                text: "Final answer.".into(),
            }),
        ],
    );
    let tool_msg = make_message(
        "t-src",
        "msg-tool-1",
        AgentMessageRole::Tool,
        vec![AgentMessageBlockContent::ToolResult(AgentToolResult {
            metrics: None,
            call_id: "tc-1".into(),
            tool_name: "bash".into(),
            content: vec![],
            is_error: false,
        })],
    );
    let reasoning_only_msg = make_message(
        "t-src",
        "msg-reasoning-only",
        AgentMessageRole::Agent,
        vec![AgentMessageBlockContent::Reasoning(AgentReasoning {
            text: "PRIVATE_ONLY".into(),
        })],
    );
    let pending_only_msg = make_message(
        "t-src",
        "msg-pending-only",
        AgentMessageRole::Agent,
        vec![AgentMessageBlockContent::AssistantText(
            AgentAssistantText {
                phase: AgentAssistantTextPhase::Pending,
                text: "UNPUBLISHED".into(),
            },
        )],
    );

    finish_turn(
        &store,
        &source_ctx,
        "t-src",
        2,
        vec![
            user_msg,
            agent_msg,
            tool_msg,
            reasoning_only_msg,
            pending_only_msg,
        ],
    )
    .await;

    let limits = WorkerDeliveryLimits::default();
    let client_fwd = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "fwd-client-1".into(),
                },
                "target",
                "source",
                "t-src",
                "msg-agent-1",
            ),
            limits,
        )
        .await
        .unwrap();

    let tool_fwd = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Tool {
                    user_id: "alice".into(),
                    caller: caller("caller", "t-call", "agent-caller"),
                    call_id: "fwd-tool-1".into(),
                    causal_origin: WorkerDeliveryCausalOrigin::FreshTurn,
                },
                "target",
                "source",
                "t-src",
                "msg-agent-1",
            ),
            limits,
        )
        .await
        .unwrap();

    assert_ne!(client_fwd.delivery_id, tool_fwd.delivery_id);
    assert_eq!(client_fwd.message_id, "msg-agent-1");
    assert_eq!(tool_fwd.message_id, "msg-agent-1");
    assert_eq!(
        client_fwd.author,
        WorkerDeliveryAuthor::Agent {
            agent_id: "agent-source".into()
        }
    );
    assert_eq!(tool_fwd.author, client_fwd.author);

    let rec = store
        .delivery_record(&tool_fwd.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rec.text, "Visible note. Final answer.");
    assert!(!rec.text.contains("SECRET_"));
    assert_eq!(
        rec.forward_source_turn,
        Some(AgentTurnRef::new("source", "t-src"))
    );

    let user_fwd = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "fwd-user".into(),
                },
                "target",
                "source",
                "t-src",
                "msg-user-1",
            ),
            limits,
        )
        .await
        .unwrap();
    assert_eq!(
        user_fwd.author,
        WorkerDeliveryAuthor::User {
            user_id: "alice".into()
        }
    );
    assert_eq!(user_fwd.message_id, "msg-user-1");

    for (msg_id, expected_code) in [
        ("msg-tool-1", ErrorCode::PermissionDenied),
        ("msg-reasoning-only", ErrorCode::PermissionDenied),
        ("msg-pending-only", ErrorCode::PermissionDenied),
        ("msg-missing", ErrorCode::ResourceNotFound),
    ] {
        let err = store
            .reserve_delivery(
                &forward_req(
                    WorkerDeliveryRequester::Client {
                        user_id: "alice".into(),
                        client_request_id: format!("deny-{msg_id}"),
                    },
                    "target",
                    "source",
                    "t-src",
                    msg_id,
                ),
                limits,
            )
            .await
            .unwrap_err();
        assert!(err.is_code(expected_code), "{msg_id}: {err:?}");
    }

    let active_err = store
        .reserve_delivery(
            &forward_req(
                WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "deny-active".into(),
                },
                "target",
                "caller",
                "t-call",
                "seed-input-t-call",
            ),
            limits,
        )
        .await
        .unwrap_err();
    assert!(active_err.is_code(ErrorCode::ResourceNotFound));
}
