use super::*;
use crate::rpc_host::tests::UnusedFiles;
use crate::TalosWorkerResources;
use agent_protocol::{
    AgentContext, AgentExecutionCommand, AgentExecutionSettlement, AgentRunCheckpoint,
    AgentRunIntent, AgentRunParams, AgentRunSettlement, AgentRunSettlementReceiver,
    AgentSessionContext, AgentSessionEventsParams, MAX_EXECUTION_PAGE_EVENTS,
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::Arc;
use std::time::Duration;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEvent, AgentEventPayload, AgentMessage,
    AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole,
    AgentMessageStatus, AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnRef,
    AgentTurnStarted, AgentUserContent,
};
use talos_agent_store::{
    WorkerDeliveryCausalOrigin, WorkerDeliveryInput, WorkerDeliveryLimits,
    WorkerDeliveryPreparationOutcome, WorkerDeliveryReceiptStatus, WorkerDeliveryRequester,
    WorkerDeliveryReservationRequest, WorkerExecutionStore,
};
use talos_config::{Config, TalosPaths, WorkspaceDefinition};
use talos_types::{AgentCaller, SessionTreeIdentity};

#[path = "session_delivery_policy_tests.rs"]
mod policy_tests;
#[path = "session_delivery_race_tests.rs"]
mod race_tests;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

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
                                let json = r#"{"id":"chatcmpl-1","model":"mock-model","choices":[{"index":0,"message":{"role":"assistant","content":"ACK"},"finish_reason":"stop"}],"usage":{"prompt_tokens":3,"completion_tokens":1,"total_tokens":4}}"#;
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

    fn call_count(&self) -> usize {
        self.calls.load(Ordering::SeqCst)
    }

    async fn shutdown(mut self) {
        self.stop.cancel();
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

async fn read_http_json(socket: &mut TcpStream) -> serde_json::Value {
    let mut bytes = Vec::new();
    let body_start = loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0);
        bytes.extend_from_slice(&chunk[..read]);
        if let Some(index) = bytes.windows(4).position(|part| part == b"\r\n\r\n") {
            break index + 4;
        }
    };
    let headers = String::from_utf8_lossy(&bytes[..body_start]).to_string();
    let length: usize = headers
        .lines()
        .find_map(|line| {
            line.to_ascii_lowercase()
                .strip_prefix("content-length:")
                .map(|value| value.trim().parse().unwrap())
        })
        .unwrap_or(0);
    while bytes.len() < body_start + length {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap();
        assert_ne!(read, 0);
        bytes.extend_from_slice(&chunk[..read]);
    }
    serde_json::from_slice(&bytes[body_start..body_start + length]).unwrap()
}

fn worker_config(home: &Path, llm_endpoint: &str) -> Config {
    let mut config = Config::default()
        .with_runtime_paths(TalosPaths::from_home(home.to_owned()))
        .with_workspace_definition(WorkspaceDefinition::new("workspace-1", home));
    config.apply_derived_paths();
    config.memory.reflection_enabled = false;
    config.llm = serde_json::from_value(serde_json::json!({
        "provider": "mock-llm",
        "model": "mock-model",
        "custom_providers": {
            "mock-llm": {
                "name": "Mock LLM",
                "protocol": "chat",
                "base_url": llm_endpoint,
                "models": [{ "id": "mock-model", "context_window": 32768 }]
            }
        }
    }))
    .unwrap();
    config
}

fn write_worker_config_file(config: &Config) -> Config {
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(config).unwrap();
    if let Some(obj) = value.get_mut("logging").and_then(|v| v.as_object_mut()) {
        obj.remove("file");
    }
    if let Some(obj) = value.get_mut("storage").and_then(|v| v.as_object_mut()) {
        obj.remove("connection_string");
    }
    std::fs::write(config.source_path(), serde_json::to_string(&value).unwrap()).unwrap();
    config.clone()
}

fn worker_resources() -> TalosWorkerResources {
    TalosWorkerResources {
        attachment_reader: Arc::new(UnusedFiles),
        tool_image_store: Arc::new(UnusedFiles),
        session_owner: None,
    }
}

// These fixtures exercise explicit admission phases. Automatic draining has its own tests.
async fn build_manual_worker(config: Config) -> TalosWorker {
    let startup = crate::WorkerStartup::exclusive(&config).unwrap();
    TalosWorker::build_manual_delivery(config, worker_resources(), startup)
        .await
        .unwrap()
}

async fn build_manual_personal_worker(config: Config) -> TalosWorker {
    let startup = crate::WorkerStartup::personal(&config).await.unwrap();
    let worker = TalosWorker::build_manual_delivery(config, worker_resources(), startup)
        .await
        .unwrap();
    worker.start_acp_provisioning();
    worker
}

async fn seed_primary_session(
    worker: &TalosWorker,
    session_id: &str,
    agent_id: &str,
    user_id: &str,
    turn_id: &str,
    finish: bool,
) -> AgentSessionContext {
    let config = worker.config().read().unwrap().clone();
    let scope = AgentSessionContext {
        definition: None,
        agent_id: agent_id.into(),
        session_id: session_id.into(),
        workspace: config.resolve_workspace("workspace-1", user_id).unwrap(),
    };
    let model_selection = talos_types::resolve_default_model_selection(&config.llm).unwrap();
    let cmd = AgentExecutionCommand::Run {
        params: Box::new(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: scope.clone(),
                turn_id: turn_id.into(),
                project_id: Some("proj-1".into()),
                working_directory: None,
                environment: None,
                model: None,
                model_selection,
                permission_mode: None,
            },
            input: AgentMessage {
                message_id: format!("seed-msg-{turn_id}"),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: format!("seed-blk-{turn_id}"),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                        text: "seed".into(),
                    }),
                    started_at: 1,
                    completed_at: Some(1),
                }],
                created_at: 1,
                completed_at: Some(1),
            },
            intent: AgentRunIntent::Start,
        }),
    };
    let identity = AgentTurnRef::new(session_id, turn_id);
    let started = AgentEvent {
        identity: identity.clone(),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    worker
        .execution_store()
        .admit(
            &scope,
            &cmd,
            vec![started],
            &AgentRunCheckpoint {
                last_sequence: 1,
                messages: vec![],
                metrics: AgentRunMetrics::default(),
            },
        )
        .await
        .unwrap();
    if finish {
        finish_seeded_turn(&worker.execution_store(), &scope, turn_id, 2, vec![]).await;
    }
    scope
}

async fn finish_seeded_turn(
    store: &WorkerExecutionStore,
    scope: &AgentSessionContext,
    turn_id: &str,
    start_seq: u64,
    messages: Vec<AgentMessage>,
) {
    let identity = AgentTurnRef::new(&scope.session_id, turn_id);
    let mut events = Vec::new();
    let mut seq = start_seq;
    for msg in &messages {
        let mut started = msg.clone();
        started.status = AgentMessageStatus::InProgress;
        started.completed_at = None;
        started.blocks.clear();
        events.push(AgentEvent {
            identity: identity.clone(),
            sequence: seq,
            occurred_at: 2,
            payload: AgentEventPayload::MessageStarted(talos_agent_api::AgentMessageStarted {
                message: started,
            }),
        });
        seq += 1;
        events.push(AgentEvent {
            identity: identity.clone(),
            sequence: seq,
            occurred_at: 2,
            payload: AgentEventPayload::MessageCompleted(msg.clone()),
        });
        seq += 1;
    }
    events.push(AgentEvent {
        identity,
        sequence: seq,
        occurred_at: 2,
        payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    });
    store
        .append(
            scope,
            events,
            &AgentRunCheckpoint {
                last_sequence: seq,
                messages,
                metrics: AgentRunMetrics::default(),
            },
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: vec![],
                metrics: AgentRunMetrics::default(),
            }),
        )
        .await
        .unwrap();
}

async fn execution_sqlite_pool(worker: &TalosWorker) -> sqlx::SqlitePool {
    let path = worker
        .config()
        .read()
        .unwrap()
        .talos_paths()
        .data_dir
        .join("worker/execution.sqlite");
    sqlx::SqlitePool::connect_with(sqlx::sqlite::SqliteConnectOptions::new().filename(path))
        .await
        .unwrap()
}

async fn run_ordinary_harness_turn(
    worker: &TalosWorker,
    scope: &AgentSessionContext,
    turn_id: &str,
    text: &str,
) -> AgentRunSettlementReceiver {
    let (host, auth) = worker
        .ensure_local_execution(Some(SessionOwnerKind::Server))
        .await
        .unwrap();
    let harness = worker
        .local_harness(&host, &scope.agent_id, &auth, host.local_coordinator_id())
        .unwrap();
    let config = worker.config().read().unwrap().clone();
    let model_selection = talos_types::resolve_default_model_selection(&config.llm).unwrap();
    let execution = harness
        .start(AgentRunParams {
            subagent_limit: None,
            command: None,
            automation_origin: None,
            delivery_input: None,
            context: AgentContext {
                tree_identity: SessionTreeIdentity::Primary,
                history_cursor: None,
                session: scope.clone(),
                turn_id: turn_id.into(),
                project_id: Some("proj-1".into()),
                working_directory: None,
                environment: None,
                model: None,
                model_selection,
                permission_mode: None,
            },
            input: AgentMessage {
                message_id: format!("msg-{turn_id}"),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: format!("blk-{turn_id}"),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                        text: text.into(),
                    }),
                    started_at: 1,
                    completed_at: Some(1),
                }],
                created_at: 1,
                completed_at: Some(1),
            },
            intent: AgentRunIntent::Start,
        })
        .await
        .unwrap();
    execution.admission.permit.consume().await.unwrap();
    drop(execution.events);
    execution.settlement
}

#[tokio::test]
async fn real_harness_admits_reserved_delivery_retires_fifo_and_replays_without_extra_provider_call(
) {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = build_manual_worker(config.clone()).await;

    let caller =
        seed_primary_session(&worker, "caller-1", "default", "alice", "seed-c", false).await;
    let target =
        seed_primary_session(&worker, "target-1", "default", "alice", "seed-t", true).await;
    let store = worker.execution_store();

    let d1 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Tool {
                    user_id: "alice".into(),
                    caller: AgentCaller {
                        session_id: caller.session_id.clone(),
                        turn_id: "seed-c".into(),
                        agent_id: "default".into(),
                    },
                    call_id: "call-1".into(),
                    causal_origin: WorkerDeliveryCausalOrigin::FreshTurn,
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "first delivered input".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let d2 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-2".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "second delivered input".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // End caller Turn before dispatch: caller active Turn is not required at admission time.
    finish_seeded_turn(&store, &caller, "seed-c", 2, vec![]).await;

    let outcome = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    let WorkerDeliveryReceiptStatus::Admitted { turn } = outcome.receipt.status.clone() else {
        panic!("expected Admitted, got {:?}", outcome.receipt.status);
    };
    assert_eq!(turn.session_id, target.session_id);
    assert!(matches!(
        outcome.completion.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 1);

    // FIFO retired d1, leaving only d2 pending.
    let pending = store
        .pending_deliveries_for_target(&target.session_id, "alice")
        .await
        .unwrap();
    assert_eq!(pending.len(), 1);
    assert_eq!(pending[0].delivery_id, d2.delivery_id);

    // Execution journal preserves delivery_input on the User MessageCompleted fact.
    let page = store
        .read_events(AgentSessionEventsParams {
            session: target.clone(),
            after_cursor: None,
            limit: MAX_EXECUTION_PAGE_EVENTS,
        })
        .await
        .unwrap();
    let delivery_facts: Vec<_> = page
        .events
        .iter()
        .filter(|fact| fact.event.identity == turn)
        .collect();
    assert!(delivery_facts
        .iter()
        .any(|fact| fact.delivery_input.as_deref() == Some(d1.delivery_id.as_str())));

    // Replay after lost ACK / restart: zero extra Provider calls!
    drop(store);
    worker.shutdown().await.unwrap();
    drop(worker);
    let restarted = build_manual_worker(config).await;
    let replayed = restarted
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(replayed.completion.is_none());
    assert_eq!(
        replayed.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { turn }
    );
    assert_eq!(llm.call_count(), 1);

    restarted.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn crash_before_commit_expired_ttl_and_lost_ack_after_commit_preserve_same_ids_and_single_provider_call(
) {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = build_manual_worker(config.clone()).await;
    let target =
        seed_primary_session(&worker, "target-crash", "default", "alice", "seed", true).await;
    let store = worker.execution_store();

    let d1 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-crash".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "crash recovery".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    // Simulate crash right after persisting prepared IDs & submitting_uncertain, before Harness start.
    let default_selection = talos_types::resolve_default_model_selection(&config.llm).unwrap();
    let default_model = default_selection
        .clone()
        .resolve_in_catalog(talos_types::resolve_model_catalog(&config.llm))
        .unwrap();
    let WorkerDeliveryPreparationOutcome::Ready(prep) = store
        .prepare_delivery_admission(
            &d1.delivery_id,
            "alice",
            true,
            false,
            Ok(talos_agent_store::WorkerDeliveryPreparedContext {
                history_cursor: Some(talos_types::SessionHistoryCursor {
                    history_generation: 0,
                    completed_turn_id: None,
                    completed_event_sequence: 0,
                }),
                project_id: Some("proj-1".into()),
                working_directory: None,
                environment: None,
                model: Some(default_model.clone()),
                model_selection: default_selection.clone(),
                permission_mode: None,
            }),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready");
    };
    let old_ts = chrono::Utc::now().timestamp() - 40 * 24 * 3600;
    let pool = execution_sqlite_pool(&worker).await;
    sqlx::query(
        "UPDATE session_deliveries SET prepared_at = ?, created_at = ? WHERE delivery_id = ?",
    )
    .bind(old_ts)
    .bind(old_ts)
    .bind(&d1.delivery_id)
    .execute(&pool)
    .await
    .unwrap();
    pool.close().await;

    drop(store);
    worker.shutdown().await.unwrap();
    drop(worker);

    // Restarted Worker reconciles proven absence, reuses exact same prepared IDs (past 24h TTL), and executes once.
    let restarted = build_manual_worker(config.clone()).await;
    let outcome = restarted
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    let WorkerDeliveryReceiptStatus::Admitted { turn } = outcome.receipt.status.clone() else {
        panic!("expected Admitted");
    };
    assert_eq!(turn.turn_id, prep.turn_id);
    assert!(matches!(
        outcome.completion.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 1);
    let pool = execution_sqlite_pool(&restarted).await;
    let request: String =
        sqlx::query_scalar("SELECT request_json FROM turn_admissions WHERE delivery_id = ?")
            .bind(&d1.delivery_id)
            .fetch_one(&pool)
            .await
            .unwrap();
    let agent_protocol::AgentExecutionCommand::Run { params } =
        serde_json::from_str(&request).unwrap()
    else {
        panic!("expected Run")
    };
    assert_eq!(params.context.turn_id, prep.turn_id);
    assert_eq!(params.command.as_ref(), Some(&prep.command));
    assert_eq!(
        sqlx::query_scalar::<_, i64>(
            "SELECT COUNT(*) FROM session_deliveries WHERE delivery_id = ?"
        )
        .bind(&d1.delivery_id)
        .fetch_one(&pool)
        .await
        .unwrap(),
        0
    );

    // Simulate dropped response after atomic commit: reopen Worker on unchanged committed state and retry.
    pool.close().await;
    restarted.shutdown().await.unwrap();
    drop(restarted);
    let restarted = build_manual_worker(config.clone()).await;
    let lost_ack_recovered = restarted
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert!(lost_ack_recovered.completion.is_none());
    assert_eq!(
        lost_ack_recovered.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { turn }
    );
    assert_eq!(llm.call_count(), 1);

    // Simulate crash AFTER turn_admissions commit while Turn is still active (before TurnCompleted), then restart.
    let d2 = restarted
        .execution_store()
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-midturn-crash".into(),
                },
                target_session_id: target.session_id.clone(),
                input: WorkerDeliveryInput::Text {
                    text: "midturn crash".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();
    let WorkerDeliveryPreparationOutcome::Ready(prep2) = restarted
        .execution_store()
        .prepare_delivery_admission(
            &d2.delivery_id,
            "alice",
            true,
            false,
            Ok(talos_agent_store::WorkerDeliveryPreparedContext {
                history_cursor: Some(talos_types::SessionHistoryCursor {
                    history_generation: 0,
                    completed_turn_id: None,
                    completed_event_sequence: 0,
                }),
                project_id: Some("proj-1".into()),
                working_directory: None,
                environment: None,
                model: None,
                model_selection: default_selection,
                permission_mode: None,
            }),
        )
        .await
        .unwrap()
    else {
        panic!("expected Ready for d2");
    };
    let d2_params = prep2.canonical_run_params();
    let d2_identity = d2_params.context.identity();
    let d2_block = d2_params.input.blocks[0].clone();
    let mut d2_started_msg = d2_params.input.clone();
    d2_started_msg.status = AgentMessageStatus::InProgress;
    d2_started_msg.completed_at = None;
    d2_started_msg.blocks.clear();
    let mut d2_started_blk = d2_block.clone();
    d2_started_blk.status = AgentMessageBlockStatus::Running;
    d2_started_blk.completed_at = None;
    let d2_cmd = AgentExecutionCommand::Run {
        params: Box::new(d2_params.clone()),
    };
    restarted
        .execution_store()
        .admit(
            &target,
            &d2_cmd,
            vec![
                AgentEvent {
                    identity: d2_identity.clone(),
                    sequence: 1,
                    occurred_at: prep2.prepared_at,
                    payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
                },
                AgentEvent {
                    identity: d2_identity.clone(),
                    sequence: 2,
                    occurred_at: prep2.prepared_at,
                    payload: AgentEventPayload::MessageStarted(
                        talos_agent_api::AgentMessageStarted {
                            message: d2_started_msg,
                        },
                    ),
                },
                AgentEvent {
                    identity: d2_identity.clone(),
                    sequence: 3,
                    occurred_at: prep2.prepared_at,
                    payload: AgentEventPayload::MessageBlockStarted(
                        talos_agent_api::AgentMessageBlockStarted {
                            message_id: d2_params.input.message_id.clone(),
                            block: d2_started_blk,
                        },
                    ),
                },
                AgentEvent {
                    identity: d2_identity.clone(),
                    sequence: 4,
                    occurred_at: prep2.prepared_at,
                    payload: AgentEventPayload::MessageBlockCompleted(
                        talos_agent_api::AgentMessageBlockCompleted {
                            message_id: d2_params.input.message_id.clone(),
                            block: d2_block,
                        },
                    ),
                },
                AgentEvent {
                    identity: d2_identity.clone(),
                    sequence: 5,
                    occurred_at: prep2.prepared_at,
                    payload: AgentEventPayload::MessageCompleted(d2_params.input.clone()),
                },
            ],
            &AgentRunCheckpoint {
                last_sequence: 5,
                messages: vec![d2_params.input],
                metrics: AgentRunMetrics::default(),
            },
        )
        .await
        .unwrap();
    restarted.shutdown().await.unwrap();
    drop(restarted);

    let restarted2 = build_manual_worker(config).await;
    let after_midturn_crash = restarted2
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d2.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: Some(SessionOwnerKind::Server),
        })
        .await
        .unwrap();
    assert_eq!(
        after_midturn_crash.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { turn: d2_identity }
    );
    assert_eq!(llm.call_count(), 1);

    restarted2.shutdown().await.unwrap();
    llm.shutdown().await;
}

#[tokio::test]
async fn worker_auth_revocation_never_bypasses_auth_or_duplicates_provider_calls() {
    let llm = MockLlmServer::start().await;
    let home = tempfile::tempdir().unwrap();
    let config = write_worker_config_file(&worker_config(home.path(), &llm.endpoint));
    let worker = build_manual_worker(config).await;
    seed_primary_session(&worker, "target-lease", "default", "alice", "seed", true).await;
    let store = worker.execution_store();

    let d1 = store
        .reserve_delivery(
            &WorkerDeliveryReservationRequest {
                requester: WorkerDeliveryRequester::Client {
                    user_id: "alice".into(),
                    client_request_id: "cli-lease".into(),
                },
                target_session_id: "target-lease".into(),
                input: WorkerDeliveryInput::Text {
                    text: "lease check".into(),
                },
                authorization_boundary: None,
            },
            WorkerDeliveryLimits::default(),
        )
        .await
        .unwrap();

    let (host, auth) = worker.start_local(SessionOwnerKind::Server).await.unwrap();
    host.execution.clear_local_auth();

    let err = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: None,
        })
        .await
        .err()
        .expect("cleared local auth must be rejected by Worker authorization");
    assert!(err.is_code(ErrorCode::Unauthenticated));
    assert_eq!(llm.call_count(), 0);
    assert_eq!(
        store
            .delivery_receipt(&d1.delivery_id, "alice")
            .await
            .unwrap()
            .unwrap()
            .status,
        WorkerDeliveryReceiptStatus::Pending
    );

    // Restore valid local auth and admit cleanly with one Provider call.
    host.execution.install_local_auth(&auth).unwrap();
    let outcome = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: None,
        })
        .await
        .unwrap();
    let WorkerDeliveryReceiptStatus::Admitted { turn } = outcome.receipt.status else {
        panic!("expected Admitted after auth restoration");
    };
    assert!(matches!(
        outcome.completion.unwrap().recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(llm.call_count(), 1);

    // Revoking local auth after commit still blocks unauthorized calls without altering admitted state,
    // and restoring reconciles to the same Turn with zero extra Provider calls.
    host.execution.clear_local_auth();
    assert!(worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id.clone(),
            user_id: "alice".into(),
            session_owner_kind: None,
        })
        .await
        .is_err());
    host.execution.install_local_auth(&auth).unwrap();
    let replayed = worker
        .admit_reserved_delivery(WorkerAdmitDeliveryRequest {
            delivery_id: d1.delivery_id,
            user_id: "alice".into(),
            session_owner_kind: None,
        })
        .await
        .unwrap();
    assert_eq!(
        replayed.receipt.status,
        WorkerDeliveryReceiptStatus::Admitted { turn }
    );
    assert_eq!(llm.call_count(), 1);

    worker.shutdown().await.unwrap();
    llm.shutdown().await;
}
