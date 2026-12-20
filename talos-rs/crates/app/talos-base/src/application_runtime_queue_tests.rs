//! End-to-end ordering of Worker-local queued input and durable deliveries.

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
    //    U1 stays queued and blocks D2.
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

    // 4. The Worker must run U1 before D2 without another client request.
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
