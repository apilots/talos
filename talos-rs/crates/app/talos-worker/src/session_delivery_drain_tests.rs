use crate::rpc_host::tests::UnusedFiles;
use crate::{TalosWorker, TalosWorkerResources, WorkerAdmitDeliveryRequest};
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentExecutionSettlement, AgentRunCheckpoint,
    AgentRunIntent, AgentRunParams, AgentSessionContext, SessionQueueOwnerReconcile,
    SessionQueuePriorityUpdate, SessionScanScope,
};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentRunMetrics,
    AgentStopReason, AgentTurnCompleted, AgentTurnFailed, AgentTurnRef, AgentTurnStarted,
    AgentUserContent,
};
use talos_agent_store::{
    WorkerDeliveryInput, WorkerDeliveryLimits, WorkerDeliveryReceiptStatus,
    WorkerDeliveryRequester, WorkerDeliveryReservationRequest, WorkerExecutionStore,
};
use talos_config::{Config, TalosPaths, WorkspaceDefinition};
use talos_error::ErrorCode;
use talos_types::SessionTreeIdentity;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

#[path = "session_delivery_drain/fairness_tests.rs"]
mod fairness_tests;

struct MockLlmServer {
    endpoint: String,
    calls: Arc<AtomicUsize>,
    hold_next: Arc<AtomicBool>,
    held_reached: Arc<Notify>,
    release: Arc<Notify>,
    stop: tokio_util::sync::CancellationToken,
    task: Option<tokio::task::JoinHandle<()>>,
}

impl MockLlmServer {
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let calls = Arc::new(AtomicUsize::new(0));
        let hold_next = Arc::new(AtomicBool::new(false));
        let held_reached = Arc::new(Notify::new());
        let release = Arc::new(Notify::new());
        let stop = tokio_util::sync::CancellationToken::new();

        let c_calls = calls.clone();
        let c_hold = hold_next.clone();
        let c_held = held_reached.clone();
        let c_rel = release.clone();
        let c_stop = stop.clone();

        let task = tokio::spawn(async move {
            loop {
                tokio::select! {
                    biased;
                    _ = c_stop.cancelled() => break,
                    accepted = listener.accept() => {
                        let Ok((mut socket, _)) = accepted else { break };
                        let calls = c_calls.clone();
                        let hold_next = c_hold.clone();
                        let held_reached = c_held.clone();
                        let release = c_rel.clone();
                        tokio::spawn(async move {
                            let body = read_http_json(&mut socket).await;
                            calls.fetch_add(1, Ordering::SeqCst);
                            let streaming = body.get("stream").and_then(|v| v.as_bool()) == Some(true);
                            if hold_next.swap(false, Ordering::SeqCst) {
                                held_reached.notify_waiters();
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

        Self {
            endpoint: format!("http://{addr}/v1"),
            calls,
            hold_next,
            held_reached,
            release,
            stop,
            task: Some(task),
        }
    }
}

impl Drop for MockLlmServer {
    fn drop(&mut self) {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            task.abort();
        }
    }
}

async fn read_http_json(socket: &mut TcpStream) -> serde_json::Value {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let header_end = loop {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return serde_json::Value::Null;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let headers = String::from_utf8_lossy(&buf[..header_end]);
    let content_len = headers
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.eq_ignore_ascii_case("content-length")
                .then(|| v.trim().parse::<usize>().ok())
                .flatten()
        })
        .unwrap_or(0);
    while buf.len() < header_end + content_len {
        let n = socket.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    serde_json::from_slice(&buf[header_end..header_end + content_len]).unwrap_or_default()
}

fn worker_config(home: &Path, endpoint: &str) -> Config {
    let mut config = Config::default()
        .with_runtime_paths(TalosPaths::from_home(home.to_owned()))
        .with_workspace_definition(WorkspaceDefinition::new("default", home));
    config.apply_derived_paths();
    config.memory.reflection_enabled = false;
    config.llm = serde_json::from_value(serde_json::json!({
        "provider": "mock-llm",
        "model": "mock-model",
        "custom_providers": {
            "mock-llm": {
                "name": "Mock LLM",
                "protocol": "chat",
                "base_url": endpoint,
                "models": [{ "id": "mock-model", "context_window": 32768 }]
            }
        }
    }))
    .unwrap();
    config
}

async fn build_worker(home: &Path, endpoint: &str) -> (TalosWorker, AgentSessionContext) {
    let config = worker_config(home, endpoint);
    let resolved_ws = config.resolve_workspace("default", "alice").unwrap();
    let worker = TalosWorker::build(
        config,
        TalosWorkerResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            agent_control: None,
            automation_control: None,
        },
    )
    .await
    .unwrap();
    worker.use_local_resources(|_| {
        Box::pin(async {
            Ok(TalosWorkerResources {
                attachment_reader: Arc::new(UnusedFiles),
                tool_image_store: Arc::new(UnusedFiles),
                agent_control: None,
                automation_control: None,
            })
        })
    });
    worker
        .start_local(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap();
    let agent_id = worker.harnesses()[0].0.clone();
    let template = AgentSessionContext {
        agent_id,
        session_id: "template".into(),
        workspace: resolved_ws,
        definition: None,
    };
    (worker, template)
}

fn session_for(template: &AgentSessionContext, session_id: &str) -> AgentSessionContext {
    let mut ctx = template.clone();
    ctx.session_id = session_id.into();
    ctx
}

async fn seed_idle_session(store: &WorkerExecutionStore, ctx: &AgentSessionContext, turn_id: &str) {
    let identity = AgentTurnRef::new(&ctx.session_id, turn_id);
    let msg = AgentMessage {
        message_id: format!("seed-msg-{turn_id}"),
        turn_id: turn_id.into(),
        role: AgentMessageRole::User,
        blocks: vec![AgentMessageBlock {
            block_id: format!("blk-{turn_id}"),
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "seed".into(),
            }),
            status: AgentMessageBlockStatus::Completed,
            started_at: 1,
            completed_at: Some(1),
        }],
        status: AgentMessageStatus::Completed,
        created_at: 1,
        completed_at: Some(1),
    };
    let params = AgentRunParams {
        subagent_limit: None,
        command: None,
        automation_origin: None,
        delivery_input: None,
        context: AgentContext {
            tree_identity: SessionTreeIdentity::Primary,
            history_cursor: None,
            session: ctx.clone(),
            turn_id: turn_id.into(),
            project_id: None,
            working_directory: None,
            environment: None,
            model: None,
            model_selection: talos_types::ModelSelection::without_reasoning(
                talos_types::ModelRef {
                    provider: "mock-llm".into(),
                    id: "mock-model".into(),
                },
            ),
            permission_mode: None,
        },
        input: msg.clone(),
        intent: AgentRunIntent::Start,
    };
    store
        .admit(
            ctx,
            &AgentExecutionCommand::Run {
                params: Box::new(params),
            },
            vec![
                AgentEvent {
                    identity: identity.clone(),
                    sequence: 1,
                    occurred_at: 1,
                    payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
                },
                AgentEvent {
                    identity: identity.clone(),
                    sequence: 2,
                    occurred_at: 1,
                    payload: AgentEventPayload::MessageCompleted(msg),
                },
            ],
            &AgentRunCheckpoint {
                last_sequence: 2,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
        )
        .await
        .unwrap();
    store
        .append(
            ctx,
            vec![AgentEvent {
                identity,
                sequence: 3,
                occurred_at: 2,
                payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                    stop_reason: AgentStopReason::EndTurn,
                }),
            }],
            &AgentRunCheckpoint {
                last_sequence: 3,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
            Some(AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
}

async fn reserve_client_text(
    store: &WorkerExecutionStore,
    req_id: &str,
    target_session_id: &str,
    text: &str,
) -> talos_agent_store::WorkerDeliveryReceipt {
    store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: req_id.into(),
                },
                target_session_id: target_session_id.into(),
                input: WorkerDeliveryInput::Text { text: text.into() },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap()
}

async fn wait_for_receipt(
    store: &WorkerExecutionStore,
    delivery_id: &str,
    predicate: impl Fn(&WorkerDeliveryReceiptStatus) -> bool,
) -> WorkerDeliveryReceiptStatus {
    for _ in 0..100 {
        let receipt = store
            .delivery_receipt(delivery_id, "alice")
            .await
            .unwrap()
            .unwrap();
        if predicate(&receipt.status) {
            return receipt.status;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    store
        .delivery_receipt(delivery_id, "alice")
        .await
        .unwrap()
        .unwrap()
        .status
}

#[tokio::test]
async fn busy_session_drains_fifo_automatically_on_idle_without_automation() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let (worker, template) = build_worker(home.path(), &mock.endpoint).await;
    let target = session_for(&template, "busy-fifo");
    seed_idle_session(&worker.execution_store, &target, "t-seed").await;

    // Hold the first live Turn inside the provider so the Session is genuinely busy.
    mock.hold_next.store(true, Ordering::SeqCst);
    let (host, auth) = worker.ensure_local_execution(None).await.unwrap();
    let harness = host
        .execution
        .local_harness(
            target.agent_id.clone(),
            auth,
            host.local_coordinator_id().to_owned(),
            host.local_resources(),
        )
        .unwrap();
    let busy_msg = AgentMessage {
        message_id: "busy-msg-1".into(),
        turn_id: "t-busy".into(),
        role: AgentMessageRole::User,
        blocks: vec![AgentMessageBlock {
            block_id: "blk-busy".into(),
            content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                text: "busy user turn".into(),
            }),
            status: AgentMessageBlockStatus::Completed,
            started_at: 10,
            completed_at: Some(10),
        }],
        status: AgentMessageStatus::Completed,
        created_at: 10,
        completed_at: Some(10),
    };
    let exec = harness
        .start(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: target.clone(),
                turn_id: "t-busy".into(),
                project_id: None,
                working_directory: None,
                environment: None,
                model: None,
                model_selection: talos_types::ModelSelection::without_reasoning(
                    talos_types::ModelRef {
                        provider: "mock-llm".into(),
                        id: "mock-model".into(),
                    },
                ),
                permission_mode: None,
            },
            input: busy_msg,
            intent: AgentRunIntent::Start,
        })
        .await
        .unwrap();
    exec.admission.permit.consume().await.unwrap();
    drop(exec.events);
    mock.held_reached.notified().await;

    // Reserve two deliveries while the Session is busy.
    let d1 = reserve_client_text(&worker.execution_store, "req-1", "busy-fifo", "first").await;
    let d2 = reserve_client_text(&worker.execution_store, "req-2", "busy-fifo", "second").await;

    // Drain pass while busy defers both deliveries and records backoff.
    assert_eq!(worker.drain_pending_deliveries_once().await.unwrap(), 0);
    assert!(worker.delivery_drain.has_backoff("busy-fifo"));
    assert_eq!(
        worker
            .execution_store
            .delivery_receipt(&d1.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );

    // Release the busy Turn -> WorkerExecution idle hook wakes drain automatically!
    mock.release.notify_waiters();
    let _ = exec.settlement.recv().await;

    let s1 = wait_for_receipt(&worker.execution_store, &d1.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Admitted { .. })
    })
    .await;
    let s2 = wait_for_receipt(&worker.execution_store, &d2.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Admitted { .. })
    })
    .await;
    assert!(matches!(s1, WorkerDeliveryReceiptStatus::Admitted { .. }));
    assert!(matches!(s2, WorkerDeliveryReceiptStatus::Admitted { .. }));
    for _ in 0..100 {
        if mock.calls.load(Ordering::SeqCst) == 3 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(mock.calls.load(Ordering::SeqCst), 3);

    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn queue_hold_unresolved_fail_closed_and_reconcile_wake_drain() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let (worker, template) = build_worker(home.path(), &mock.endpoint).await;
    let target = session_for(&template, "held-session");
    seed_idle_session(&worker.execution_store, &target, "t-seed").await;

    let epoch1 = worker.claim_session_queue_owner("owner-a").await.unwrap();
    worker
        .publish_session_queue_priority(SessionQueuePriorityUpdate {
            session_id: "held-session".into(),
            generation: 0,
            owner_id: "owner-a".into(),
            owner_epoch: epoch1,
            revision: 1,
            pending_user_count: 0,
            queue_held: true,
        })
        .await
        .unwrap();

    let d1 = reserve_client_text(&worker.execution_store, "req-hold", "held-session", "held").await;
    assert_eq!(worker.drain_pending_deliveries_once().await.unwrap(), 0);
    assert_eq!(
        worker
            .execution_store
            .delivery_receipt(&d1.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );

    // Mark single owner unresolved (disconnect fail-closed): still defers.
    worker
        .execution_store
        .mark_queue_owner_unresolved("owner-a")
        .await
        .unwrap();
    worker.delivery_drain.clear_all_backoff();
    assert_eq!(worker.drain_pending_deliveries_once().await.unwrap(), 0);

    // Reconcile against real owner with new Worker-allocated epoch -> wakes drain and admits D1!
    let epoch2 = worker.claim_session_queue_owner("owner-a").await.unwrap();
    assert!(epoch2 > epoch1);
    worker
        .reconcile_session_queue_owner(SessionQueueOwnerReconcile {
            owner_id: "owner-a".into(),
            owner_epoch: epoch2,
            revision: 1,
            entries: vec![],
        })
        .await
        .unwrap();

    let status = wait_for_receipt(&worker.execution_store, &d1.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Admitted { .. })
    })
    .await;
    assert!(matches!(
        status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn cancelled_and_cleared_heads_settle_rejected_and_stopping_blocks_new_admissions() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let (worker, template) = build_worker(home.path(), &mock.endpoint).await;
    worker.set_delivery_scan_scope(SessionScanScope::Disabled);

    let target = session_for(&template, "cancel-target");
    seed_idle_session(&worker.execution_store, &target, "t-seed").await;

    let d1 = reserve_client_text(&worker.execution_store, "r-cancel", "cancel-target", "old").await;

    // Commit a cancellation event after D1's authorization boundary, followed by a later success.
    let cancel_turn = AgentTurnRef::new("cancel-target", "t-cancelled");
    let cancel_msg = AgentMessage {
        message_id: "m-cancel".into(),
        turn_id: "t-cancelled".into(),
        role: AgentMessageRole::User,
        blocks: vec![],
        status: AgentMessageStatus::Completed,
        created_at: 20,
        completed_at: Some(20),
    };
    worker
        .execution_store
        .admit(
            &target,
            &AgentExecutionCommand::Run {
                params: Box::new(AgentRunParams {
                    subagent_limit: None,
                    command: None,
                    automation_origin: None,
                    delivery_input: None,
                    context: AgentContext {
                        tree_identity: SessionTreeIdentity::Primary,
                        history_cursor: None,
                        session: target.clone(),
                        turn_id: "t-cancelled".into(),
                        project_id: None,
                        working_directory: None,
                        environment: None,
                        model: None,
                        model_selection: talos_types::ModelSelection::without_reasoning(
                            talos_types::ModelRef {
                                provider: "mock-llm".into(),
                                id: "mock-model".into(),
                            },
                        ),
                        permission_mode: None,
                    },
                    input: cancel_msg.clone(),
                    intent: AgentRunIntent::Start,
                }),
            },
            vec![
                AgentEvent {
                    identity: cancel_turn.clone(),
                    sequence: 1,
                    occurred_at: 20,
                    payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
                },
                AgentEvent {
                    identity: cancel_turn.clone(),
                    sequence: 2,
                    occurred_at: 20,
                    payload: AgentEventPayload::MessageCompleted(cancel_msg),
                },
            ],
            &AgentRunCheckpoint {
                last_sequence: 2,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
        )
        .await
        .unwrap();
    worker
        .execution_store
        .append(
            &target,
            vec![AgentEvent {
                identity: cancel_turn,
                sequence: 3,
                occurred_at: 21,
                payload: AgentEventPayload::TurnFailed(AgentTurnFailed {
                    error: talos_error::TalosError::new(ErrorCode::Cancelled, "cancelled")
                        .to_api_error(),
                    retryable: false,
                }),
            }],
            &AgentRunCheckpoint {
                last_sequence: 3,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
            Some(AgentExecutionSettlement::Finished {
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();

    // Reserve a freshly authorized D2 AFTER the cancellation!
    let d2 =
        reserve_client_text(&worker.execution_store, "r-fresh", "cancel-target", "fresh").await;

    // Enable scan -> D1 is rejected by cancellation boundary, then D2 immediately drains and admits!
    worker.set_delivery_scan_scope(SessionScanScope::All);
    let s1 = wait_for_receipt(&worker.execution_store, &d1.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Rejected { .. })
    })
    .await;
    assert!(matches!(s1, WorkerDeliveryReceiptStatus::Rejected { .. }));
    let s2 = wait_for_receipt(&worker.execution_store, &d2.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Admitted { .. })
    })
    .await;
    assert!(matches!(s2, WorkerDeliveryReceiptStatus::Admitted { .. }));

    // After shutdown begins, no new admissions run.
    worker.shutdown().await.unwrap();
    let d3 = reserve_client_text(
        &worker.execution_store,
        "r-after-stop",
        "cancel-target",
        "late",
    )
    .await;
    assert_eq!(worker.drain_pending_deliveries_once().await.unwrap(), 0);
    assert_eq!(
        worker
            .execution_store
            .delivery_receipt(&d3.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );
}

#[tokio::test]
async fn shutdown_background_tasks_does_not_hang_on_active_turn_before_stop_execution() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    // Block the mock LLM response so the admitted Turn stays active during shutdown.
    mock.hold_next.store(true, Ordering::SeqCst);
    let (worker, template) = build_worker(home.path(), &mock.endpoint).await;
    let target = session_for(&template, "active-shutdown");
    seed_idle_session(&worker.execution_store, &target, "t-seed").await;

    let d1 = reserve_client_text(
        &worker.execution_store,
        "r-active",
        "active-shutdown",
        "hold me",
    )
    .await;
    let _ = worker.drain_pending_deliveries_once().await.unwrap();
    mock.held_reached.notified().await;
    let status = wait_for_receipt(&worker.execution_store, &d1.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Admitted { .. })
    })
    .await;
    assert!(matches!(
        status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));

    // Server shutdown calls `shutdown_background_tasks` BEFORE `stop_execution`.
    // The mock LLM response is still held (`mock.release` not notified yet), so the Turn
    // cannot settle. Without the duplicate settlement watcher, `shutdown_background_tasks`
    // must still return promptly instead of deadlocking forever!
    tokio::time::timeout(Duration::from_secs(15), worker.shutdown_background_tasks())
        .await
        .expect("shutdown_background_tasks must not hang waiting for active Turn settlement")
        .unwrap();

    mock.release.notify_waiters();
    worker.stop_execution(Duration::from_secs(5)).await.unwrap();
    worker
        .shutdown_harnesses(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn non_embedded_worker_disallows_local_scheduler_and_delivery_admission() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let config = worker_config(home.path(), &mock.endpoint);
    let resolved_ws = config.resolve_workspace("default", "alice").unwrap();
    let worker = TalosWorker::build(
        config,
        TalosWorkerResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            agent_control: None,
            automation_control: None,
        },
    )
    .await
    .unwrap();

    // Start a non-embedded execution boundary (like a standalone registered Worker).
    let execution =
        crate::ingress::WorkerExecution::new("remote-node-1".into(), worker.config(), vec![]);
    let _ = worker
        .execution_host(
            "remote-node-1",
            talos_error::SessionOwnerKind::Server,
            false,
            || execution,
        )
        .unwrap();

    let agent_id = worker.harnesses()[0].0.clone();
    let target = AgentSessionContext {
        agent_id,
        session_id: "remote-sess".into(),
        workspace: resolved_ws,
        definition: None,
    };
    seed_idle_session(&worker.execution_store, &target, "t-seed").await;
    let d1 = reserve_client_text(
        &worker.execution_store,
        "r-remote",
        "remote-sess",
        "should not run locally",
    )
    .await;

    // Local drain scheduler must NOT scan or admit on non-embedded hosts.
    assert_eq!(worker.drain_pending_deliveries_once().await.unwrap(), 0);
    assert_eq!(mock.calls.load(Ordering::SeqCst), 0);

    // Direct local admission must fail explicitly rather than faking support.
    let Err(err) = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: None,
        })
        .await
    else {
        panic!("non-embedded Worker must reject local delivery admission");
    };
    assert_eq!(err.error_code(), ErrorCode::Conflict);

    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn personal_sibling_startup_preserves_live_owner_and_prunes_dead_owner_lease() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let config = worker_config(home.path(), &mock.endpoint);
    let resolved_ws = config.resolve_workspace("default", "alice").unwrap();
    let make_resources = || TalosWorkerResources {
        attachment_reader: Arc::new(UnusedFiles),
        tool_image_store: Arc::new(UnusedFiles),
        agent_control: None,
        automation_control: None,
    };

    // Personal Worker A starts first and claims owner-A with a live User priority on sess-1.
    let worker_a = TalosWorker::build_personal(
        config.clone(),
        make_resources(),
        talos_types::BrowserHostKind::Server,
    )
    .await
    .unwrap();
    worker_a.use_local_resources(move |_| Box::pin(async move { Ok(make_resources()) }));
    let _ = worker_a
        .start_local(talos_error::SessionOwnerKind::Tui)
        .await
        .unwrap();
    let agent_id = worker_a.harnesses()[0].0.clone();
    let target = AgentSessionContext {
        agent_id,
        session_id: "personal-sess".into(),
        workspace: resolved_ws,
        definition: None,
    };
    seed_idle_session(&worker_a.execution_store, &target, "t-seed").await;

    let epoch_a = worker_a
        .claim_session_queue_owner("personal-owner-a")
        .await
        .unwrap();
    worker_a
        .publish_session_queue_priority(SessionQueuePriorityUpdate {
            session_id: "personal-sess".into(),
            generation: 0,
            owner_id: "personal-owner-a".into(),
            owner_epoch: epoch_a,
            revision: 1,
            pending_user_count: 1,
            queue_held: false,
        })
        .await
        .unwrap();
    let d1 = reserve_client_text(
        &worker_a.execution_store,
        "r-personal",
        "personal-sess",
        "wait for user",
    )
    .await;

    // Personal Worker B joins the SAME TALOS_HOME while Worker A is alive!
    // Worker B MUST NOT mark Worker A unresolved or clear Worker A's live priority.
    let worker_b = TalosWorker::build_personal(
        config,
        make_resources(),
        talos_types::BrowserHostKind::Server,
    )
    .await
    .unwrap();
    worker_b.use_local_resources(move |_| Box::pin(async move { Ok(make_resources()) }));
    worker_b.set_delivery_scan_scope(SessionScanScope::Disabled);
    let _ = worker_b
        .start_local(talos_error::SessionOwnerKind::Desktop)
        .await
        .unwrap();
    let epoch_b = worker_b
        .claim_session_queue_owner("personal-owner-b")
        .await
        .unwrap();
    assert!(epoch_b > epoch_a);
    worker_b
        .reconcile_session_queue_owner(SessionQueueOwnerReconcile {
            owner_id: "personal-owner-b".into(),
            owner_epoch: epoch_b,
            revision: 1,
            entries: vec![],
        })
        .await
        .unwrap();

    // Still blocked by Worker A's live owner!
    worker_b.set_delivery_scan_scope(SessionScanScope::All);
    assert_eq!(worker_b.drain_pending_deliveries_once().await.unwrap(), 0);
    assert_eq!(
        worker_b
            .execution_store
            .delivery_receipt(&d1.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );

    // Simulate Worker A crashing (releasing its OS file locks without calling release_session_queue_owner).
    worker_a.queue_owner_leases.release_all();
    worker_a.shutdown().await.unwrap();

    // Worker B probes the dead owner lease, prunes only owner-A, and drains d1!
    worker_b.delivery_drain.clear_all_backoff();
    let _ = worker_b.drain_pending_deliveries_once().await.unwrap();
    let status = wait_for_receipt(&worker_b.execution_store, &d1.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Admitted { .. })
    })
    .await;
    assert!(matches!(
        status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));

    worker_b.shutdown().await.unwrap();
}

#[tokio::test]
async fn dead_sibling_owner_blocking_only_loop_without_pending_deliveries_is_pruned() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let config = worker_config(home.path(), &mock.endpoint);
    let resolved_ws = config.resolve_workspace("default", "alice").unwrap();
    let make_resources = || TalosWorkerResources {
        attachment_reader: Arc::new(UnusedFiles),
        tool_image_store: Arc::new(UnusedFiles),
        agent_control: None,
        automation_control: None,
    };

    let worker_a = TalosWorker::build_personal(
        config.clone(),
        make_resources(),
        talos_types::BrowserHostKind::Server,
    )
    .await
    .unwrap();
    worker_a.use_local_resources(move |_| Box::pin(async move { Ok(make_resources()) }));
    worker_a.set_delivery_scan_scope(SessionScanScope::Disabled);
    let _ = worker_a
        .start_local(talos_error::SessionOwnerKind::Tui)
        .await
        .unwrap();
    let agent_id = worker_a.harnesses()[0].0.clone();
    let ctx = AgentSessionContext {
        agent_id,
        session_id: "loop-only".into(),
        workspace: resolved_ws,
        definition: None,
    };
    seed_idle_session(&worker_a.execution_store, &ctx, "t-loop-seed").await;

    // Owner A blocks `loop-only` with pending User priority (NO pending deliveries exist anywhere!).
    let epoch_a = worker_a
        .claim_session_queue_owner("sibling-loop-a")
        .await
        .unwrap();
    worker_a
        .publish_session_queue_priority(SessionQueuePriorityUpdate {
            session_id: "loop-only".into(),
            generation: 0,
            owner_id: "sibling-loop-a".into(),
            owner_epoch: epoch_a,
            revision: 1,
            pending_user_count: 1,
            queue_held: false,
        })
        .await
        .unwrap();

    let worker_b = TalosWorker::build_personal(
        config,
        make_resources(),
        talos_types::BrowserHostKind::Server,
    )
    .await
    .unwrap();
    worker_b.use_local_resources(move |_| Box::pin(async move { Ok(make_resources()) }));
    worker_b.set_delivery_scan_scope(SessionScanScope::Disabled);
    let _ = worker_b
        .start_local(talos_error::SessionOwnerKind::Desktop)
        .await
        .unwrap();

    // Simulate Worker A crashing without releasing its queue owner.
    worker_a.queue_owner_leases.release_all();
    worker_a.shutdown().await.unwrap();

    // Worker B's drain pass prunes dead owner even with ZERO pending deliveries!
    worker_b.set_delivery_scan_scope(SessionScanScope::All);
    assert_eq!(worker_b.drain_pending_deliveries_once().await.unwrap(), 0);
    assert!(worker_b
        .execution_store
        .list_all_queue_owners()
        .await
        .unwrap()
        .is_empty());

    worker_b.shutdown().await.unwrap();
}

#[tokio::test]
async fn fresh_generation_delivery_progresses_after_clear_with_old_uncertain_still_pending() {
    let home = tempfile::tempdir().unwrap();
    let mock = MockLlmServer::start().await;
    let (worker, template) = build_worker(home.path(), &mock.endpoint).await;
    worker.set_delivery_scan_scope(SessionScanScope::Disabled);

    let ctx = session_for(&template, "cleared-uncertain");
    seed_idle_session(&worker.execution_store, &ctx, "t-gen0").await;

    // 1. Old-generation delivery left `submitting_uncertain` without committed admission.
    let d_uncertain = reserve_client_text(
        &worker.execution_store,
        "req-uncertain-gen0",
        "cleared-uncertain",
        "old uncertain",
    )
    .await;
    let prepared = worker
        .execution_store
        .prepare_delivery_admission(
            &d_uncertain.delivery_id,
            "alice",
            true,
            false,
            Ok(talos_agent_store::WorkerDeliveryPreparedContext {
                history_cursor: None,
                project_id: None,
                working_directory: None,
                environment: None,
                model: None,
                model_selection: talos_types::ModelSelection::without_reasoning(
                    talos_types::ModelRef {
                        provider: "test".into(),
                        id: "mock-model".into(),
                    },
                ),
                permission_mode: None,
            }),
        )
        .await
        .unwrap();
    assert!(matches!(
        prepared,
        talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(_)
    ));

    // 2. Old-generation delivery still `reserved` (must be rejected, not skipped).
    let d_stale = reserve_client_text(
        &worker.execution_store,
        "req-stale-gen0",
        "cleared-uncertain",
        "old reserved",
    )
    .await;

    // Clear session -> generation advances 0 -> 1.
    worker.execution_store.clear(&ctx, 0).await.unwrap();

    // 3. Fresh generation-1 delivery.
    let d_fresh = reserve_client_text(
        &worker.execution_store,
        "req-fresh-gen1",
        "cleared-uncertain",
        "fresh gen 1",
    )
    .await;

    // Enable drain: d_stale settles Rejected, d_fresh progresses to Admitted, d_uncertain stays Pending!
    worker.set_delivery_scan_scope(SessionScanScope::All);
    let fresh_status = wait_for_receipt(&worker.execution_store, &d_fresh.delivery_id, |s| {
        matches!(s, WorkerDeliveryReceiptStatus::Admitted { .. })
    })
    .await;
    assert!(matches!(
        fresh_status,
        WorkerDeliveryReceiptStatus::Admitted { .. }
    ));
    let stale_status = worker
        .execution_store
        .delivery_receipt(&d_stale.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap()
        .status;
    assert!(matches!(
        stale_status,
        WorkerDeliveryReceiptStatus::Rejected { .. }
    ));
    let uncertain_status = worker
        .execution_store
        .delivery_receipt(&d_uncertain.delivery_id, "alice")
        .await
        .unwrap()
        .unwrap()
        .status;
    assert_eq!(uncertain_status, WorkerDeliveryReceiptStatus::Pending);

    worker.shutdown().await.unwrap();
}
