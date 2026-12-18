use agent_protocol::AgentExecutionCommand;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEventPayload, AgentMessageBlockContent,
    AgentMessageRole, AgentTurnRef, AgentTurnStarted,
};
use talos_types::{AgentPath, SessionTreeIdentity};

use crate::execution::test_fixtures::{checkpoint, command, event};

use super::*;

#[tokio::test]
async fn scope_denials_and_replay_clear_or_retire_revalidation() {
    let (_dir, store) = open_store().await;

    let caller_ctx = seed_primary(&store, "caller", "agent-a", "t-call", false).await;
    let target_ctx = seed_primary(&store, "target", "agent-b", "t-tgt", true).await;
    let source_ctx = session_ctx("source", "alice", "ws-3", "agent-c");
    let child_ctx = session_ctx("child", "alice", "ws-1", "agent-a");
    let retired_ctx = session_ctx("retired", "alice", "ws-1", "agent-a");
    let bob_ctx = session_ctx("bob-s", "bob", "ws-1", "agent-b");
    let unknown_ctx = session_ctx("unknown", "alice", "ws-1", "agent-a");

    seed_run(
        &store,
        &source_ctx,
        "t-src",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    finish_turn(
        &store,
        &source_ctx,
        "t-src",
        2,
        vec![make_message(
            "t-src",
            "src-msg",
            AgentMessageRole::Agent,
            vec![AgentMessageBlockContent::AssistantText(
                AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: "forwardable".into(),
                },
            )],
        )],
    )
    .await;
    seed_run(
        &store,
        &child_ctx,
        "t-child",
        SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("caller", "t-call"),
            tree_root_session_id: "caller".into(),
            path: AgentPath::root().join("sub").unwrap(),
        },
        false,
    )
    .await;
    seed_run(
        &store,
        &retired_ctx,
        "t-ret",
        SessionTreeIdentity::Primary,
        true,
    )
    .await;
    store.retire(&retired_ctx).await.unwrap();
    seed_run(
        &store,
        &bob_ctx,
        "t-bob",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;

    let mut unknown_started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    unknown_started.identity = AgentTurnRef::new("unknown", "t-unk");
    let mut unknown_cmd = command();
    if let AgentExecutionCommand::Input { ref mut params } = unknown_cmd {
        params.identity = AgentTurnRef::new("unknown", "t-unk");
    }
    store
        .admit(
            &unknown_ctx,
            &unknown_cmd,
            vec![unknown_started],
            &checkpoint(1),
        )
        .await
        .unwrap();

    let limits = WorkerDeliveryLimits::default();

    for bad_target in ["child", "retired", "bob-s", "unknown", "absent"] {
        let err = store
            .reserve_delivery(
                &client_text_req("alice", &format!("bad-tgt-{bad_target}"), bad_target, "hi"),
                limits,
            )
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::PermissionDenied), "{bad_target}");
    }

    for bad_src in ["child", "retired", "bob-s", "unknown", "absent"] {
        let err = store
            .reserve_delivery(
                &forward_req(
                    WorkerDeliveryRequester::Client {
                        user_id: "alice".into(),
                        client_request_id: format!("bad-src-{bad_src}"),
                    },
                    "target",
                    bad_src,
                    "t-src",
                    "src-msg",
                ),
                limits,
            )
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::PermissionDenied), "{bad_src}");
    }

    for (bad_caller, key) in [
        (caller("child", "t-child", "agent-a"), "child-caller"),
        (caller("caller", "not-active", "agent-a"), "inactive-turn"),
        (caller("caller", "t-call", "forged-agent"), "wrong-agent"),
        (caller("bob-s", "t-bob", "agent-b"), "foreign-caller"),
    ] {
        let err = store
            .reserve_delivery(
                &tool_text_req(
                    "alice",
                    bad_caller,
                    key,
                    WorkerDeliveryCausalOrigin::FreshTurn,
                    "target",
                    "hi",
                ),
                limits,
            )
            .await
            .unwrap_err();
        assert!(err.is_code(ErrorCode::PermissionDenied), "{key}");
    }

    seed_primary(&store, "forward-target", "agent-a", "t-fwd", true).await;
    let valid_fwd = forward_req(
        WorkerDeliveryRequester::Tool {
            user_id: "alice".into(),
            caller: caller("caller", "t-call", "agent-a"),
            call_id: "fwd-reval".into(),
            causal_origin: WorkerDeliveryCausalOrigin::FreshTurn,
        },
        "forward-target",
        "source",
        "t-src",
        "src-msg",
    );
    let reserved = store.reserve_delivery(&valid_fwd, limits).await.unwrap();
    assert_eq!(reserved.caller_generation, Some(0));
    assert_eq!(reserved.target_generation, 0);
    assert_eq!(reserved.forward_source_generation, Some(0));

    store.clear(&source_ctx, 0).await.unwrap();
    let cleared_src_err = store
        .reserve_delivery(&valid_fwd, limits)
        .await
        .unwrap_err();
    assert!(cleared_src_err.is_code(ErrorCode::Conflict));

    let valid_text = tool_text_req(
        "alice",
        caller("caller", "t-call", "agent-a"),
        "text-reval",
        WorkerDeliveryCausalOrigin::FreshTurn,
        "target",
        "recheck me",
    );
    store.reserve_delivery(&valid_text, limits).await.unwrap();
    finish_turn(&store, &caller_ctx, "t-call", 2, vec![]).await;
    store.reserve_delivery(&valid_text, limits).await.unwrap();

    store.clear(&target_ctx, 0).await.unwrap();
    let cleared_tgt_err = store
        .reserve_delivery(&valid_text, limits)
        .await
        .unwrap_err();
    assert!(cleared_tgt_err.is_code(ErrorCode::Conflict));

    store.retire(&target_ctx).await.unwrap();
    let retired_tgt_err = store
        .reserve_delivery(&valid_text, limits)
        .await
        .unwrap_err();
    assert!(retired_tgt_err.is_code(ErrorCode::PermissionDenied));

    seed_primary(&store, "target-2", "agent-b", "t-tgt2", true).await;
    seed_run(
        &store,
        &caller_ctx,
        "t-call-2",
        SessionTreeIdentity::Primary,
        false,
    )
    .await;
    let caller_reval_req = tool_text_req(
        "alice",
        caller("caller", "t-call-2", "agent-a"),
        "caller-reval",
        WorkerDeliveryCausalOrigin::FreshTurn,
        "target-2",
        "recheck caller",
    );
    store
        .reserve_delivery(&caller_reval_req, limits)
        .await
        .unwrap();
    finish_turn(&store, &caller_ctx, "t-call-2", 2, vec![]).await;
    store.clear(&caller_ctx, 0).await.unwrap();
    let cleared_caller_err = store
        .reserve_delivery(&caller_reval_req, limits)
        .await
        .unwrap_err();
    assert!(cleared_caller_err.is_code(ErrorCode::Conflict));

    store.retire(&caller_ctx).await.unwrap();
    let retired_caller_err = store
        .reserve_delivery(&caller_reval_req, limits)
        .await
        .unwrap_err();
    assert!(retired_caller_err.is_code(ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn preauthorized_boundary_cannot_survive_clear_and_text_must_fit_after_escaping() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent", "turn", true).await;
    store.clear(&target, 0).await.unwrap();
    let mut stale = client_text_req("alice", "stale", "target", "hello");
    stale.authorization_boundary = Some(WorkerDeliveryBoundary {
        target_generation: 0,
        event_offset: 0,
    });
    assert!(store
        .reserve_delivery(&stale, Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let escaped = client_text_req(
        "alice",
        "escaped",
        "target",
        &r#"""#.repeat(agent_protocol::MAX_EXECUTION_EVENT_BYTES / 2),
    );
    assert!(store
        .reserve_delivery(&escaped, Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert_eq!(total_delivery_rows(&store).await, 0);
}

#[tokio::test]
async fn settled_receipts_replay_after_clear_without_requeueing_or_bypassing_retirement() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "target", "agent", "turn", true).await;
    let accepted = client_text_req("alice", "accepted", "target", "hello");
    let denied = client_text_req("alice", "denied", "target", "other");
    let limits = WorkerDeliveryLimits::default();
    let a = store.reserve_delivery(&accepted, limits).await.unwrap();
    let b = store.reserve_delivery(&denied, limits).await.unwrap();
    admit_delivery_fixture(&store, &a.delivery_id, "turn").await;
    sqlx::query("UPDATE session_deliveries SET status='rejected', rejected_reason='cancelled' WHERE delivery_id=?")
        .bind(&b.delivery_id).execute(&store.pool).await.unwrap();
    store.clear(&target, 0).await.unwrap();
    let replay = store.reserve_delivery(&accepted, limits).await.unwrap();
    assert_eq!(replay.delivery_id, a.delivery_id);
    assert!(
        matches!(replay.status, WorkerDeliveryReceiptStatus::Admitted { turn } if turn.turn_id == "turn")
    );
    let rejected = store.reserve_delivery(&denied, limits).await.unwrap();
    assert_eq!(rejected.delivery_id, b.delivery_id);
    assert!(
        matches!(rejected.status, WorkerDeliveryReceiptStatus::Rejected { reason } if reason == "cancelled")
    );
    assert_eq!(total_delivery_rows(&store).await, 2);
    store.retire(&target).await.unwrap();
    assert!(store
        .reserve_delivery(&accepted, limits)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn clear_carries_local_delivery_context_but_never_revives_invalidated_policy() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "clear-target", "agent-b", "seed", true).await;
    let before = store
        .latest_session_prepared_context("clear-target", 0)
        .await
        .unwrap()
        .unwrap();
    store.clear(&target, 0).await.unwrap();
    assert_eq!(
        store
            .published_delivery_policy("clear-target", 1)
            .await
            .unwrap(),
        Some(before.clone())
    );
    store.clear(&target, 1).await.unwrap();
    assert_eq!(
        store
            .published_delivery_policy("clear-target", 2)
            .await
            .unwrap(),
        Some(before)
    );
    store
        .invalidate_delivery_policy("clear-target")
        .await
        .unwrap();
    store.clear(&target, 2).await.unwrap();
    assert!(store
        .published_delivery_policy("clear-target", 3)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
}

#[tokio::test]
async fn local_fallback_after_clear_yields_to_new_admitted_permissions_and_directory() {
    let (_dir, store) = open_store().await;
    let target = seed_primary(&store, "policy-target", "agent-b", "seed", true).await;
    let json: String = sqlx::query_scalar("SELECT request_json FROM turn_admissions WHERE session_id = 'policy-target' ORDER BY first_offset LIMIT 1").fetch_one(&store.pool).await.unwrap();
    let agent_protocol::AgentExecutionCommand::Run { mut params } =
        serde_json::from_str(&json).unwrap()
    else {
        unreachable!()
    };
    store.clear(&target, 0).await.unwrap();
    params.context.turn_id = "after-clear".into();
    params.context.permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
    params.context.working_directory = Some("/tmp/new-safe-directory".into());
    params.context.history_cursor = Some(talos_types::SessionHistoryCursor {
        history_generation: 1,
        ..Default::default()
    });
    params.input = make_message(
        "after-clear",
        "after-clear-input",
        AgentMessageRole::User,
        vec![],
    );
    let mut started = event(1, AgentEventPayload::TurnStarted(AgentTurnStarted {}));
    started.identity = AgentTurnRef::new("policy-target", "after-clear");
    store
        .admit(
            &target,
            &agent_protocol::AgentExecutionCommand::Run { params },
            vec![started],
            &checkpoint(1),
        )
        .await
        .unwrap();
    let context = store
        .published_delivery_policy("policy-target", 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        context.permission_mode,
        Some(talos_types::UserPermissionMode::AskForApproval)
    );
    assert_eq!(
        context.working_directory,
        Some("/tmp/new-safe-directory".into())
    );
    finish_turn(&store, &target, "after-clear", 2, vec![]).await;
    store.clear(&target, 1).await.unwrap();
    assert_eq!(
        store
            .published_delivery_policy("policy-target", 2)
            .await
            .unwrap(),
        Some(context)
    );
    store
        .invalidate_delivery_policy("policy-target")
        .await
        .unwrap();
    seed_run(
        &store,
        &target,
        "after-invalidation",
        SessionTreeIdentity::Primary,
        true,
    )
    .await;
    assert!(store
        .published_delivery_policy("policy-target", 2)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
}
