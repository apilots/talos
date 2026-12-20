//! Execution settings remain authoritative across client delivery, patching and clear.

use super::*;
use std::time::Duration;
use talos_store::session::SessionStore;
use talos_types::{
    AgentUserContent, AgentUserInput, OptionalCurrentDirectoryPatch, SessionConf,
    SessionDeliveryStatus, SessionPatch, SessionSendInput, SessionSendRequest, StartTurnRequest,
    UserPermissionMode,
};

fn send_request(key: &str) -> SessionSendRequest {
    SessionSendRequest {
        client_request_id: key.into(),
        session_id: "policy-target".into(),
        input: SessionSendInput::Text { text: key.into() },
    }
}

fn turn_request(key: &str, mode: Option<UserPermissionMode>) -> StartTurnRequest {
    StartTurnRequest {
        agent_id: None,
        git_placement: None,
        node_id: None,
        session_id: "policy-target".into(),
        input: AgentUserInput {
            content: vec![AgentUserContent::Text { text: key.into() }],
        },
        model_selection: None,
        user_permission_mode: mode,
        project_id: None,
        current_directory: None,
        client_request_id: Some(key.into()),
    }
}

async fn wait_idle(runtime: &TalosApplicationRuntime) {
    let owner = runtime.worker_rpc.as_ref().unwrap().session_owner();
    tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            let state = runtime
                .worker
                .as_ref()
                .unwrap()
                .execution_store()
                .primary_session_history_state(
                    "policy-target",
                    &talos_auth::Actor::auth_disabled().user_id,
                )
                .await;
            if let Ok(state) = state {
                // The journal commits the terminal event before the Worker drops
                // its admission reservation and finally releases its Session lease.
                if state.active_turn_id.is_none()
                    && owner.pin("policy-target").unwrap().can_reconcile()
                {
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("Turn must settle");
}

async fn start(runtime: &TalosApplicationRuntime, key: &str, mode: Option<UserPermissionMode>) {
    runtime
        .gateway
        .start_turn(
            &talos_auth::Actor::auth_disabled(),
            talos_types::talos::SessionSource::http(),
            turn_request(key, mode),
            None,
        )
        .await
        .unwrap();
    wait_idle(runtime).await;
}

async fn admit(runtime: &TalosApplicationRuntime, receipt: &talos_types::SessionSendResponse) {
    let outcome = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let outcome = runtime
                .worker
                .as_ref()
                .unwrap()
                .admit_reserved_delivery(talos_worker::WorkerAdmitDeliveryRequest {
                    delivery_id: receipt.delivery_id.clone(),
                    user_id: talos_auth::Actor::auth_disabled().user_id,
                    session_owner_kind: Some(talos_error::SessionOwnerKind::Desktop),
                })
                .await
                .unwrap();
            if matches!(
                outcome.receipt.status,
                talos_agent_store::WorkerDeliveryReceiptStatus::Pending
            ) {
                tokio::time::sleep(Duration::from_millis(20)).await;
                continue;
            }
            break outcome;
        }
    })
    .await
    .expect("delivery must admit after ordinary Turn cleanup");
    assert!(
        matches!(
            outcome.receipt.status,
            talos_agent_store::WorkerDeliveryReceiptStatus::Admitted { .. }
        ),
        "delivery unexpectedly settled: {:?}",
        outcome.receipt.status
    );
    let settlement = outcome.completion.unwrap().recv().await.unwrap();
    assert!(
        matches!(
            settlement,
            agent_protocol::AgentRunSettlement::Finished { result: Ok(()), .. }
        ),
        "delivery failed: {settlement:?}"
    );
}

async fn context(
    runtime: &TalosApplicationRuntime,
    generation: u64,
) -> talos_agent_store::WorkerDeliveryPreparedContext {
    runtime
        .worker
        .as_ref()
        .unwrap()
        .execution_store()
        .latest_session_prepared_context("policy-target", generation)
        .await
        .unwrap()
        .unwrap()
}

#[tokio::test]
async fn session_send_execution_settings_follow_patch_queue_reset_and_clear() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let hold = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let reached = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let handler_hold = hold.clone();
    let handler_reached = reached.clone();
    let handler_release = release.clone();
    let app = axum::Router::new().route("/v1/chat/completions", axum::routing::post(move |_: axum::body::Bytes| {
        let hold = handler_hold.clone();
        let reached = handler_reached.clone();
        let release = handler_release.clone();
        async move {
        if hold.swap(false, std::sync::atomic::Ordering::SeqCst) {
            reached.notify_one();
            release.notified().await;
        }
        ([("content-type", "text/event-stream")],
            "data: {\"id\":\"r\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"ok\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"r\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
    }}));
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let home = tempfile::tempdir().unwrap();
    let directory = tempfile::tempdir().unwrap();
    let mut config = super::queue_tests::isolated_config(home.path());
    config.gateway.auth = false;
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    config.llm = serde_json::from_value(serde_json::json!({
        "provider":"policy-test", "model":"mock-model", "custom_providers": {
            "policy-test": {"name":"Policy test", "protocol":"chat", "base_url":endpoint,
                "models":[{"id":"mock-model"},{"id":"other-model"}]}
        }
    }))
    .unwrap();
    crate::tests::persist_fixture_config(&config);
    let runtime = build_application_runtime_with_policy(
        config.clone(),
        Some(&super::queue_tests::migrations_dir()),
        crate::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Desktop,
            scan_scope: agent_protocol::SessionScanScope::Disabled,
        },
        crate::LocalProduct::AppServer,
        Default::default(),
    )
    .await
    .unwrap();
    let actor = talos_auth::Actor::auth_disabled();
    start(&runtime, "seed", Some(UserPermissionMode::FullAccess)).await;
    // Patching a product-only Session must not manufacture a Worker Turn or policy row.
    let mut unstarted = runtime
        .host
        .stores
        .sessions
        .get_session_record("policy-target")
        .await
        .unwrap()
        .unwrap();
    unstarted.id = "unstarted-policy".into();
    runtime
        .host
        .stores
        .sessions
        .insert_session_record(&unstarted)
        .await
        .unwrap();
    runtime
        .host
        .stores
        .sessions
        .ensure_worker_execution_session(&unstarted.id)
        .await
        .unwrap();
    runtime
        .service
        .patch_session(
            &actor,
            &unstarted.id,
            SessionPatch {
                conf: Some(SessionConf {
                    user_permission_mode: Some(UserPermissionMode::ApproveForMe),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(runtime
        .worker
        .as_ref()
        .unwrap()
        .execution_store()
        .published_delivery_policy(&unstarted.id, 0)
        .await
        .unwrap()
        .is_none());
    let queued_request = send_request("queued-before-tightening");
    let queued = runtime
        .gateway
        .send_session_message(&actor, queued_request.clone())
        .await
        .unwrap();
    assert_eq!(queued.status, SessionDeliveryStatus::Pending);
    let mut selection = context(&runtime, 0).await.model_selection;
    selection.model_ref.id = "other-model".into();
    runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                conf: Some(SessionConf {
                    model_selection: Some(selection.clone()),
                    user_permission_mode: Some(UserPermissionMode::ApproveForMe),
                }),
                current_directory: Some(OptionalCurrentDirectoryPatch::Set {
                    path: directory.path().into(),
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    admit(&runtime, &queued).await;
    let admitted = context(&runtime, 0).await;
    assert_eq!(
        admitted.permission_mode,
        Some(UserPermissionMode::ApproveForMe)
    );
    assert_eq!(admitted.model_selection, selection);
    assert_eq!(
        admitted.working_directory.as_deref(),
        Some(directory.path().canonicalize().unwrap().as_path())
    );

    let after_patch = runtime
        .gateway
        .send_session_message(&actor, send_request("after-patch"))
        .await
        .unwrap();
    admit(&runtime, &after_patch).await;
    assert_eq!(
        context(&runtime, 0).await.permission_mode,
        Some(UserPermissionMode::ApproveForMe)
    );

    // An active ordinary Turn does not prevent a fresh delivery from joining the durable queue.
    hold.store(true, std::sync::atomic::Ordering::SeqCst);
    runtime
        .gateway
        .start_turn(
            &actor,
            talos_types::talos::SessionSource::http(),
            turn_request("busy-ordinary", None),
            None,
        )
        .await
        .unwrap();
    reached.notified().await;
    let busy = runtime
        .gateway
        .send_session_message(&actor, send_request("while-busy"))
        .await
        .unwrap();
    assert_eq!(busy.status, SessionDeliveryStatus::Pending);
    release.notify_one();
    wait_idle(&runtime).await;
    admit(&runtime, &busy).await;

    let before_invalid = runtime
        .worker
        .as_ref()
        .unwrap()
        .execution_store()
        .published_delivery_policy("policy-target", 0)
        .await
        .unwrap();
    let mut invalid = send_request("invalid-input");
    invalid.input = SessionSendInput::Text { text: " ".into() };
    assert!(runtime
        .gateway
        .send_session_message(&actor, invalid)
        .await
        .is_err());
    assert!(runtime
        .gateway
        .send_session_message(
            &talos_auth::Actor::regular("foreign"),
            send_request("foreign-input")
        )
        .await
        .is_err());
    assert_eq!(
        runtime
            .worker
            .as_ref()
            .unwrap()
            .execution_store()
            .published_delivery_policy("policy-target", 0)
            .await
            .unwrap(),
        before_invalid
    );

    let pending = runtime
        .gateway
        .send_session_message(&actor, send_request("invalid-patch-pending"))
        .await
        .unwrap();
    assert!(runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                reset_permission_mode: true,
                conf: Some(SessionConf {
                    user_permission_mode: Some(UserPermissionMode::FullAccess),
                    ..Default::default()
                }),
                ..Default::default()
            }
        )
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
    admit(&runtime, &pending).await;
    assert_eq!(
        context(&runtime, 0).await.permission_mode,
        Some(UserPermissionMode::ApproveForMe)
    );

    runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                reset_permission_mode: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    // Simulate losing RefreshBinding after a successful settings commit. A pin
    // cannot remove the fence, but retrying the same reset must repair it.
    let store = runtime.worker.as_ref().unwrap().execution_store();
    store
        .invalidate_delivery_policy("policy-target")
        .await
        .unwrap();
    runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                pinned: Some(false),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(store
        .delivery_policy_invalidated("policy-target")
        .await
        .unwrap());
    runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                reset_permission_mode: true,
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert!(!store
        .delivery_policy_invalidated("policy-target")
        .await
        .unwrap());
    drop(store);
    let reset = runtime
        .gateway
        .send_session_message(&actor, send_request("reset"))
        .await
        .unwrap();
    admit(&runtime, &reset).await;
    assert_eq!(context(&runtime, 0).await.permission_mode, None);
    // start/turn changes selection on an existing Session and preserves its saved permission reset.
    let mut start_patch = turn_request("start-patch", None);
    selection.model_ref.id = "mock-model".into();
    start_patch.model_selection = Some(selection.clone());
    runtime
        .gateway
        .start_turn(
            &actor,
            talos_types::talos::SessionSource::http(),
            start_patch,
            None,
        )
        .await
        .unwrap();
    wait_idle(&runtime).await;
    let after_start = runtime
        .gateway
        .send_session_message(&actor, send_request("after-start-patch"))
        .await
        .unwrap();
    admit(&runtime, &after_start).await;
    let after_start_context = context(&runtime, 0).await;
    assert_eq!(after_start_context.permission_mode, None);
    assert_eq!(after_start_context.model_selection, selection);
    runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                conf: Some(SessionConf {
                    user_permission_mode: Some(UserPermissionMode::ApproveForMe),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();

    let settled = runtime
        .gateway
        .send_session_message(&actor, queued_request.clone())
        .await
        .unwrap();
    runtime
        .service
        .clear_session(&actor, "policy-target")
        .await
        .unwrap();
    let cleared = runtime
        .gateway
        .send_session_message(&actor, queued_request)
        .await
        .unwrap();
    assert_ne!(cleared.delivery_id, settled.delivery_id);
    admit(&runtime, &cleared).await;
    assert_eq!(
        context(&runtime, 1).await.permission_mode,
        Some(UserPermissionMode::ApproveForMe)
    );

    // Durable invalidation must survive a runtime restart and pin-only changes.
    let blocked = runtime
        .gateway
        .send_session_message(&actor, send_request("blocked-before-restart"))
        .await
        .unwrap();
    // A removed persisted checkout must not prevent tightening or resetting permissions.
    let missing_checkout = home.path().join("removed-checkout");
    runtime
        .worker
        .as_ref()
        .unwrap()
        .execution_store()
        .claim_worktree(
            &actor.user_id,
            "policy-target",
            &talos_types::SessionWorktreeBinding {
                checkout_root: missing_checkout.clone(),
                git_directory: missing_checkout.join(".git"),
                git_common_directory: home.path().join("repository/.git"),
            },
        )
        .await
        .unwrap();
    let reset_missing = runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                reset_permission_mode: true,
                ..Default::default()
            },
        )
        .await
        .expect("missing checkout must not prevent saving a permission reset");
    assert_eq!(reset_missing.effective_mode, None);
    let tightened_missing = runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                conf: Some(SessionConf {
                    user_permission_mode: Some(UserPermissionMode::ApproveForMe),
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .expect("missing checkout must not prevent saving tighter permissions");
    assert_eq!(
        tightened_missing.effective_mode,
        Some(UserPermissionMode::ApproveForMe)
    );
    runtime
        .service
        .patch_session(
            &actor,
            "policy-target",
            SessionPatch {
                pinned: Some(true),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
    drop(runtime);
    let restarted = build_application_runtime_with_policy(
        config,
        Some(&super::queue_tests::migrations_dir()),
        crate::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Desktop,
            scan_scope: agent_protocol::SessionScanScope::Disabled,
        },
        crate::LocalProduct::AppServer,
        Default::default(),
    )
    .await
    .unwrap();
    let denied = restarted
        .worker
        .as_ref()
        .unwrap()
        .admit_reserved_delivery(talos_worker::WorkerAdmitDeliveryRequest {
            delivery_id: blocked.delivery_id,
            user_id: actor.user_id,
            session_owner_kind: Some(talos_error::SessionOwnerKind::Desktop),
        })
        .await
        .err()
        .expect("invalidated policy must not fall back after restart");
    assert!(denied.is_code(talos_error::ErrorCode::ServiceUnavailable));
    restarted.shutdown().await.unwrap();
    restarted.shutdown_host().await.unwrap();
    restarted.auth_service.shutdown().await;
    server.abort();
}
