//! Integration tests for embedded queue owner lifecycle in `talos-base`:
//! - Same-home restart with stable `host_id` and `gateway.auth = true` (embedded Server).
//! - Concurrent personal runtimes sharing `TALOS_HOME` preserve each other's live priorities.

use super::*;
use std::path::PathBuf;
use talos_config::TalosPaths;

pub(super) fn migrations_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite")
}

pub(super) fn isolated_config(home: &Path) -> Config {
    let paths = TalosPaths::from_home(home.to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.agent_node.embedded_worker = true;
    config
}

#[cfg(feature = "server")]
#[tokio::test]
async fn same_home_restart_with_stable_host_id_and_auth_server_reconciles_cleanly() {
    let home = tempfile::tempdir().unwrap();
    let mut config = isolated_config(home.path());
    config.gateway.auth = true;

    let runtime1 = build_application_runtime_with_policy(
        config.clone(),
        Some(&migrations_dir()),
        crate::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Server,
            scan_scope: agent_protocol::SessionScanScope::Disabled,
        },
        crate::LocalProduct::Server,
        Default::default(),
    )
    .await
    .unwrap();
    let host_id_1 = runtime1.host_id().to_owned();
    runtime1
        .service
        .reconcile_session_queue_owner()
        .await
        .expect("initial embedded auth Server queue owner reconcile must succeed");
    runtime1.shutdown().await.unwrap();
    runtime1.shutdown_host().await.unwrap();
    runtime1.auth_service.shutdown().await;
    drop(runtime1);

    // Restart in the SAME TALOS_HOME: persisted host_id stays identical, Worker durable epoch advances.
    let runtime2 = build_application_runtime_with_policy(
        config,
        Some(&migrations_dir()),
        crate::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Server,
            scan_scope: agent_protocol::SessionScanScope::Disabled,
        },
        crate::LocalProduct::Server,
        Default::default(),
    )
    .await
    .unwrap();
    assert_eq!(runtime2.host_id(), host_id_1);
    runtime2
        .service
        .reconcile_session_queue_owner()
        .await
        .expect("restarted embedded auth Server must not be permanently rejected");

    runtime2.shutdown().await.unwrap();
    runtime2.shutdown_host().await.unwrap();
    runtime2.auth_service.shutdown().await;
}

#[tokio::test]
async fn personal_second_runtime_in_same_home_does_not_invalidate_first_live_owner() {
    let home = tempfile::tempdir().unwrap();
    let mut config = isolated_config(home.path());
    config.gateway.auth = false;

    let runtime_a = build_application_runtime_with_policy(
        config.clone(),
        Some(&migrations_dir()),
        crate::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Tui,
            scan_scope: agent_protocol::SessionScanScope::Disabled,
        },
        crate::LocalProduct::AppServer,
        Default::default(),
    )
    .await
    .unwrap();

    // Second personal runtime joins the same TALOS_HOME while runtime_a is alive.
    let runtime_b = build_application_runtime_with_policy(
        config,
        Some(&migrations_dir()),
        crate::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Desktop,
            scan_scope: agent_protocol::SessionScanScope::Selected,
        },
        crate::LocalProduct::AppServer,
        Default::default(),
    )
    .await
    .unwrap();

    // Both live personal owners can reconcile independently without invalidating each other.
    runtime_a
        .service
        .reconcile_session_queue_owner()
        .await
        .expect("runtime_a must remain valid after runtime_b joins");
    runtime_b
        .service
        .reconcile_session_queue_owner()
        .await
        .expect("runtime_b must reconcile cleanly");

    runtime_b.shutdown().await.unwrap();
    runtime_b.shutdown_host().await.unwrap();
    runtime_b.auth_service.shutdown().await;

    // Runtime A remains valid even after Runtime B cleanly shuts down and releases its own lease!
    runtime_a
        .service
        .reconcile_session_queue_owner()
        .await
        .expect("runtime_a must remain valid after runtime_b releases its lease");
    runtime_a.shutdown().await.unwrap();
    runtime_a.shutdown_host().await.unwrap();
    runtime_a.auth_service.shutdown().await;
}

#[tokio::test]
async fn worker_drain_d1_then_queued_user_then_d2_completes_without_client_action_or_replay() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::Mutex;
    use std::time::Duration;
    use talos_agent_store::{
        WorkerDeliveryInput, WorkerDeliveryLimits, WorkerDeliveryReceiptStatus,
        WorkerDeliveryRequester, WorkerDeliveryReservationRequest,
    };
    use talos_types::{
        AgentUserContent, AgentUserInput, MessageQueueAddRequest, StartTurnRequest,
        UserPermissionMode,
    };
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::Notify;

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let seen_prompts: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let hold_d1 = Arc::new(AtomicBool::new(false));
    let d1_entered = Arc::new(Notify::new());
    let d1_release = Arc::new(Notify::new());
    let stop = tokio_util::sync::CancellationToken::new();

    let srv_prompts = seen_prompts.clone();
    let srv_hold = hold_d1.clone();
    let srv_entered = d1_entered.clone();
    let srv_release = d1_release.clone();
    let srv_stop = stop.clone();
    let server_task = tokio::spawn(async move {
        loop {
            tokio::select! {
                biased;
                _ = srv_stop.cancelled() => break,
                accepted = listener.accept() => {
                    let Ok((mut socket, _)) = accepted else { break };
                    let prompts = srv_prompts.clone();
                    let hold = srv_hold.clone();
                    let entered = srv_entered.clone();
                    let release = srv_release.clone();
                    tokio::spawn(async move {
                        let mut buf = Vec::new();
                        let mut chunk = [0u8; 4096];
                        let header_end = loop {
                            let n = socket.read(&mut chunk).await.unwrap_or(0);
                            if n == 0 { return; }
                            buf.extend_from_slice(&chunk[..n]);
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                break pos + 4;
                            }
                        };
                        let headers = String::from_utf8_lossy(&buf[..header_end]);
                        let content_len = headers
                            .lines()
                            .find_map(|l| {
                                let (k, v) = l.split_once(':')?;
                                k.eq_ignore_ascii_case("content-length").then(|| v.trim().parse::<usize>().ok())?
                            })
                            .unwrap_or(0);
                        while buf.len() < header_end + content_len {
                            let n = socket.read(&mut chunk).await.unwrap_or(0);
                            if n == 0 { break; }
                            buf.extend_from_slice(&chunk[..n]);
                        }
                        let body: serde_json::Value =
                            serde_json::from_slice(&buf[header_end..header_end + content_len])
                                .unwrap_or_default();
                        let prompt = body["messages"]
                            .as_array()
                            .and_then(|msgs| {
                                msgs.iter().rev().find(|m| m["role"].as_str() == Some("user"))
                            })
                            .and_then(|m| {
                                m["content"].as_str().map(str::to_owned).or_else(|| {
                                    m["content"].as_array().and_then(|parts| {
                                        parts.iter().find_map(|p| p["text"].as_str().map(str::to_owned))
                                    })
                                })
                            })
                            .unwrap_or_default();
                        let streaming = body.get("stream").and_then(|v| v.as_bool()) == Some(true);
                        if streaming {
                            prompts.lock().unwrap().push(prompt.clone());
                        }
                        if prompt.contains("D1-payload") && hold.swap(false, Ordering::SeqCst) {
                            entered.notify_waiters();
                            release.notified().await;
                        }
                        if streaming {
                            let sse = "data: {\"id\":\"chatcmpl-1\",\"model\":\"mock-model\",\"choices\":[{\"index\":0,\"delta\":{\"role\":\"assistant\",\"content\":\"ACK\"},\"finish_reason\":null}]}\n\ndata: {\"id\":\"chatcmpl-1\",\"model\":\"mock-model\",\"choices\":[{\"index\":0,\"delta\":{},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1,\"total_tokens\":4}}\n\ndata: [DONE]\n\n";
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncache-control: no-cache\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                                sse.len()
                            );
                            let _ = socket.write_all(resp.as_bytes()).await;
                        } else {
                            let json = r#"{"id":"chatcmpl-1","model\":\"mock-model\",\"choices\":[{\"index\":0,\"message\":{\"role\":\"assistant\",\"content\":\"ACK\"},\"finish_reason\":\"stop\"}],\"usage\":{\"prompt_tokens\":3,\"completion_tokens\":1,\"total_tokens\":4}}"#;
                            let resp = format!(
                                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{json}",
                                json.len()
                            );
                            let _ = socket.write_all(resp.as_bytes()).await;
                        }
                    });
                }
            }
        }
    });

    let home = tempfile::tempdir().unwrap();
    let mut config = isolated_config(home.path());
    config.gateway.auth = false;
    config.agent.kernel.plugins.sources.clear();
    config.agent.kernel.plugins.roots.clear();
    config.llm = serde_json::from_value(serde_json::json!({
        "provider": "drain-test",
        "model": "mock-model",
        "custom_providers": {
            "drain-test": {
                "name": "Drain test",
                "protocol": "chat",
                "base_url": endpoint,
                "models": [{"id": "mock-model"}]
            }
        }
    }))
    .unwrap();
    std::fs::create_dir_all(config.talos_paths().conf_dir.clone()).unwrap();
    crate::tests::persist_fixture_config(&config);

    let runtime = build_application_runtime_with_policy(
        config,
        Some(&migrations_dir()),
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
    let session_id = "d1-user-d2-session";
    // 1. Seed the Session via one quick turn so it exists in both product and Worker stores.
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
                        text: "seed-turn".into(),
                    }],
                },
                model_selection: None,
                user_permission_mode: Some(UserPermissionMode::FullAccess),
                project_id: None,
                current_directory: None,
                client_request_id: Some("req-seed".into()),
            },
            None,
        )
        .await
        .unwrap();
    let worker = runtime.worker.as_ref().unwrap();
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            if !worker
                .execution_store()
                .terminal_events(session_id, None, 10)
                .await
                .unwrap()
                .is_empty()
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();

    // 2. Arm D1 pause, reserve D1 and D2, and let Worker drain start D1!
    hold_d1.store(true, Ordering::SeqCst);
    let d1 = worker
        .execution_store()
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: actor.user_id.clone(),
                    client_request_id: "req-d1".into(),
                },
                target_session_id: session_id.into(),
                input: WorkerDeliveryInput::Text {
                    text: "D1-payload".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let d2 = worker
        .execution_store()
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: actor.user_id.clone(),
                    client_request_id: "req-d2".into(),
                },
                target_session_id: session_id.into(),
                input: WorkerDeliveryInput::Text {
                    text: "D2-payload".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Wait for Worker drain to start D1 and hit the LLM pause barrier.
    tokio::time::timeout(Duration::from_secs(5), d1_entered.notified())
        .await
        .expect("Worker drain must start D1");

    // 3. While D1 is actively running via Worker drain, user queues U1.
    //    `try_dispatch_next` sees busy; U1 stays queued and blocks D2.
    let queue = runtime
        .service
        .add_queued_message(
            &actor,
            MessageQueueAddRequest {
                session_id: session_id.into(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "U1-payload".into(),
                    }],
                },
            },
        )
        .await
        .unwrap();
    assert_eq!(queue.messages.len(), 1);

    // 4. Release D1 with ZERO subsequent client action!
    //    Product background recovery must dispatch U1, and after U1 finishes Worker drain must admit D2!
    d1_release.notify_waiters();

    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let terminal_count = worker
                .execution_store()
                .terminal_events(session_id, None, 20)
                .await
                .unwrap()
                .len();
            let d2_admitted = matches!(
                worker
                    .execution_store()
                    .delivery_receipt(&d2.delivery_id, &actor.user_id)
                    .await
                    .unwrap()
                    .map(|r| r.status),
                Some(WorkerDeliveryReceiptStatus::Admitted { .. })
            );
            if d2_admitted && terminal_count >= 4 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    })
    .await
    .expect("D1 -> U1 -> D2 must complete automatically without subsequent client action");

    // Verify exact order, exact Turn count, and zero replays!
    let prompts = seen_prompts.lock().unwrap().clone();
    assert_eq!(
        prompts.len(),
        4,
        "exact 4 turn provider calls, no replay: {prompts:?}"
    );
    assert!(
        prompts[0].contains("seed-turn"),
        "prompt[0]={:?}",
        prompts[0]
    );
    assert!(
        prompts[1].contains("D1-payload"),
        "prompt[1]={:?}",
        prompts[1]
    );
    assert!(
        prompts[2].contains("U1-payload"),
        "prompt[2]={:?}",
        prompts[2]
    );
    assert!(
        prompts[3].contains("D2-payload"),
        "prompt[3]={:?}",
        prompts[3]
    );
    assert_eq!(
        worker
            .execution_store()
            .terminal_events(session_id, None, 20)
            .await
            .unwrap()
            .len(),
        4
    );
    assert!(runtime
        .service
        .list_message_queue(
            &actor,
            talos_types::MessageQueueListRequest {
                session_id: session_id.into(),
            },
        )
        .await
        .unwrap()
        .messages
        .is_empty());

    let d1_receipt = worker
        .execution_store()
        .delivery_receipt(&d1.delivery_id, &actor.user_id)
        .await
        .unwrap()
        .unwrap();
    let d2_receipt = worker
        .execution_store()
        .delivery_receipt(&d2.delivery_id, &actor.user_id)
        .await
        .unwrap()
        .unwrap();
    assert!(matches!(
        d1_receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    assert!(matches!(
        d2_receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));

    stop.cancel();
    let _ = server_task.await;
    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
}

#[tokio::test]
async fn disabled_cohosted_worker_schedules_metadata_only_dirty_cleanup_without_execution() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;
    use talos_service::{EmbeddedDeliveryFuture, EmbeddedSessionDeliveryPort};
    use talos_types::{
        AgentUserContent, AgentUserInput, MessageQueueAddRequest, MessageQueueDeleteRequest,
        MessageQueueListRequest,
    };
    use tokio::sync::Notify;

    struct FailOneReleasePort {
        inner: EmbeddedWorkerDeliveryPort,
        fail_next_zero_release: AtomicBool,
        cleaned_s1: Arc<Notify>,
    }

    impl EmbeddedSessionDeliveryPort for FailOneReleasePort {
        fn reserve_client_delivery<'a>(
            &'a self,
            user_id: &'a str,
            request: talos_types::SessionSendRequest,
            context: &'a agent_protocol::AgentContext,
        ) -> EmbeddedDeliveryFuture<'a, TalosResult<talos_types::SessionSendResponse>> {
            self.inner
                .reserve_client_delivery(user_id, request, context)
        }

        fn claim_session_queue_owner<'a>(
            &'a self,
            owner_id: &'a str,
        ) -> EmbeddedDeliveryFuture<'a, TalosResult<u64>> {
            self.inner.claim_session_queue_owner(owner_id)
        }

        fn publish_session_queue_priority<'a>(
            &'a self,
            update: agent_protocol::SessionQueuePriorityUpdate,
        ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>> {
            let is_s1_zero_release =
                update.session_id == "s1" && update.pending_user_count == 0 && !update.queue_held;
            if is_s1_zero_release && self.fail_next_zero_release.swap(false, Ordering::SeqCst) {
                return Box::pin(async {
                    Err(talos_error::TalosError::new(
                        talos_error::ErrorCode::ServiceUnavailable,
                        "injected release failure",
                    ))
                });
            }
            let cleaned = is_s1_zero_release.then(|| self.cleaned_s1.clone());
            Box::pin(async move {
                self.inner.publish_session_queue_priority(update).await?;
                if let Some(notify) = cleaned {
                    notify.notify_one();
                }
                Ok(())
            })
        }

        fn reconcile_session_queue_owner<'a>(
            &'a self,
            reconcile: agent_protocol::SessionQueueOwnerReconcile,
        ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>> {
            self.inner.reconcile_session_queue_owner(reconcile)
        }

        fn release_session_queue_owner<'a>(
            &'a self,
            owner_id: &'a str,
            owner_epoch: u64,
        ) -> EmbeddedDeliveryFuture<'a, TalosResult<()>> {
            self.inner
                .release_session_queue_owner(owner_id, owner_epoch)
        }

        fn has_pending_session_delivery<'a>(
            &'a self,
            session_id: &'a str,
        ) -> EmbeddedDeliveryFuture<'a, TalosResult<bool>> {
            self.inner.has_pending_session_delivery(session_id)
        }

        fn try_acquire_session_delivery_gate(
            &self,
            session_id: &str,
        ) -> Option<talos_service::EmbeddedSessionDeliveryGuard> {
            self.inner.try_acquire_session_delivery_gate(session_id)
        }

        fn acquire_session_delivery_gate<'a>(
            &'a self,
            session_id: &'a str,
        ) -> EmbeddedDeliveryFuture<'a, talos_service::EmbeddedSessionDeliveryGuard> {
            self.inner.acquire_session_delivery_gate(session_id)
        }

        fn set_delivery_scan_scope(&self, scope: agent_protocol::SessionScanScope) {
            self.inner.set_delivery_scan_scope(scope);
        }

        fn select_delivery_scan_session(&self, session_id: &str) {
            self.inner.select_delivery_scan_session(session_id);
        }
    }

    let home = tempfile::tempdir().unwrap();
    let mut config = isolated_config(home.path());
    config.gateway.auth = false;

    let runtime = build_application_runtime_with_policy(
        config,
        Some(&migrations_dir()),
        crate::SessionOwnershipPolicy {
            kind: talos_error::SessionOwnerKind::Tui,
            scan_scope: agent_protocol::SessionScanScope::Disabled,
        },
        crate::LocalProduct::AppServer,
        Default::default(),
    )
    .await
    .unwrap();
    assert!(!runtime.service.background_scan_enabled());

    let worker = runtime.worker.clone().expect("embedded worker");
    let cleaned_s1 = Arc::new(Notify::new());
    let port = Arc::new(FailOneReleasePort {
        inner: EmbeddedWorkerDeliveryPort(worker.clone()),
        fail_next_zero_release: AtomicBool::new(false),
        cleaned_s1: cleaned_s1.clone(),
    });
    runtime
        .service
        .set_embedded_session_delivery_port(port.clone());

    let actor = talos_auth::Actor::auth_disabled();
    let agent_id = worker.deployments()[0].agent_id.clone();
    for sid in ["s1", "s2"] {
        let mut record = crate::agent_node_resources_rpc::tests::session_record();
        record.id = sid.into();
        record.user_id = actor.user_id.clone();
        record.execution_node_id = "embedded".into();
        record.agent_id = agent_id.clone();
        runtime
            .host
            .stores
            .sessions
            .insert_session_record(&record)
            .await
            .unwrap();
    }

    let make_input = |text: &str| AgentUserInput {
        content: vec![AgentUserContent::Text {
            text: text.to_owned(),
        }],
    };

    // Enqueue on s1 and s2; then delete s1's row while injecting a single release publish failure
    // so s1 becomes dirty while s2 retains an undispatched User queue item.
    let q1 = runtime
        .service
        .add_queued_message(
            &actor,
            MessageQueueAddRequest {
                session_id: "s1".into(),
                input: make_input("u1"),
            },
        )
        .await
        .unwrap();
    runtime
        .service
        .add_queued_message(
            &actor,
            MessageQueueAddRequest {
                session_id: "s2".into(),
                input: make_input("u2-must-not-execute"),
            },
        )
        .await
        .unwrap();

    port.fail_next_zero_release.store(true, Ordering::SeqCst);
    runtime
        .service
        .delete_queued_message(
            &actor,
            MessageQueueDeleteRequest {
                session_id: "s1".into(),
                message_id: q1.messages[0].id.clone(),
            },
        )
        .await
        .unwrap();

    // Wait for the scheduled metadata-only cleanup job to automatically flush s1's dirty priority.
    tokio::time::timeout(Duration::from_secs(5), cleaned_s1.notified())
        .await
        .expect("Disabled cohosted Worker must schedule metadata-only dirty cleanup");

    // Verify execution was NOT enabled: s2's queued User message remains undispatched and idle.
    let q2 = runtime
        .service
        .list_message_queue(
            &actor,
            MessageQueueListRequest {
                session_id: "s2".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(q2.messages.len(), 1);
    assert!(worker
        .execution_store()
        .terminal_events("s2", None, 10)
        .await
        .unwrap()
        .is_empty());

    runtime.shutdown().await.unwrap();
    runtime.shutdown_host().await.unwrap();
    runtime.auth_service.shutdown().await;
}
