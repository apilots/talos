use super::*;
use opendal::{services::Memory, Operator};
use std::collections::BTreeMap;
use talos_agent::AgentEventPipeline;
use talos_agent_api::{
    AgentAssistantText, AgentAssistantTextPhase, AgentEventPayload as CanonicalAgentEventPayload,
    AgentMessage, AgentMessageBlockContent, AgentMessageBlockDeltaContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus, AgentPendingInput, AgentRunMetrics, AgentStopReason,
    AgentToolCall, AgentToolCallArguments, AgentToolCallArgumentsDelta, AgentToolProgress,
    AgentTurnRef, AgentTurnStarted,
};
use talos_app_protocol::requests::ClientRequestParams;
use talos_app_server::{AppServerApplication, TalosApplicationAdapter};
use talos_service::FileService;
use talos_store::file::DatabaseFileStore;
use talos_store::project::ProjectStore;
use talos_store::session::{
    DatabaseSessionStore, SessionRecord, SessionStore, SessionTreeIdentity,
};
use talos_types::talos::{SessionSourceProvider, SessionSourceType, TalosToolProgressKind};

pub(super) fn test_router(state: Arc<HttpApiState>) -> Router {
    HttpServer::product_routes()
        .layer(axum::Extension(test_auth()))
        .with_state(state)
}

pub(super) fn auth_router(state: Arc<HttpApiState>) -> Router {
    HttpServer::product_routes()
        .with_state(state.clone())
        .layer(middleware::from_fn_with_state(state, auth_middleware))
}

pub(super) async fn response_success_json<T: serde::de::DeserializeOwned>(
    response: axum::response::Response,
) -> T {
    expect_success(response_json(response).await)
}

pub(crate) async fn get_response(router: Router, path: &str) -> axum::response::Response {
    let request = Request::builder()
        .uri(path)
        .body(Body::empty())
        .expect("request should build");
    router
        .oneshot(request)
        .await
        .expect("request should succeed")
}

pub(crate) async fn post_json(
    router: Router,
    path: &str,
    body: impl Into<Body>,
    idempotency_key: Option<&str>,
) -> axum::response::Response {
    let mut request = Request::builder()
        .method("POST")
        .uri(path)
        .header("content-type", "application/json");
    if let Some(key) = idempotency_key {
        request = request.header("idempotency-key", key);
    }
    router
        .oneshot(request.body(body.into()).expect("request should build"))
        .await
        .unwrap_or_else(|error| panic!("POST {path} failed: {error}"))
}

pub(crate) async fn response_json<T: serde::de::DeserializeOwned>(
    response: axum::response::Response,
) -> T {
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .expect("response body should be readable");
    serde_json::from_slice(&bytes).expect("response body should be valid JSON")
}

pub(super) async fn rpc_body(
    state: &HttpApiState,
    actor: &talos_service::Actor,
    params: ClientRequestParams,
) -> Value {
    let method = params.method();
    TalosApplicationAdapter::new(state.app.clone(), 32)
        .dispatch(actor, rpc_request(params))
        .await
        .unwrap_or_else(|error| panic!("{method:?} failed through App Server: {error:?}"))
        .body
}

// Reads use a single immutable state. Compare the entire serialized payload before decoding it.
pub(super) async fn shared_get<T: serde::de::DeserializeOwned>(
    state: &Arc<HttpApiState>,
    path: &str,
    params: ClientRequestParams,
) -> T {
    let response = get_response(test_router(state.clone()), path).await;
    assert_eq!(response.status(), StatusCode::OK, "GET {path}");
    let http: Value = response_success_json(response).await;
    let rpc = rpc_body(
        state,
        &talos_service::Actor::regular("static-token"),
        params,
    )
    .await;
    assert_eq!(http, rpc, "HTTP and App Server disagree for {path}");
    serde_json::from_value(http).unwrap()
}

fn rpc_request(
    params: talos_app_protocol::requests::ClientRequestParams,
) -> talos_app_protocol::requests::ClientRequest {
    talos_app_protocol::requests::ClientRequest {
        computer_id: None,
        method: params.method(),
        params,
    }
}

pub(crate) fn test_config_reload_hook(
    config: talos_types::TalosConfig,
) -> talos_worker::config::ConfigReloadHook {
    let active = Arc::new(std::sync::RwLock::new(config));
    Arc::new(move |trigger| {
        let mut next = active
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .clone();
        match trigger {
            talos_worker::config::ConfigReloadTrigger::Llm(llm) => next.llm = *llm,
            talos_worker::config::ConfigReloadTrigger::WebSearch(web_search) => {
                next.agent.kernel.tools.web_search = *web_search;
            }
            talos_worker::config::ConfigReloadTrigger::AgentProviders(providers) => {
                next.agent.providers = providers
            }
            talos_worker::config::ConfigReloadTrigger::Explicit => {}
        }
        let active = active.clone();
        Ok(talos_worker::config::ConfigReloadPlan::new(move || {
            *active
                .write()
                .unwrap_or_else(|poisoned| poisoned.into_inner()) = next;
        }))
    })
}

pub(crate) async fn test_file_service(
    projects: std::sync::Arc<dyn ProjectStore>,
    config: talos_config::FileStorageConfig,
) -> std::sync::Arc<FileService> {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let operator = Operator::new(Memory::default()).unwrap().finish();
    std::sync::Arc::new(
        FileService::new(
            std::sync::Arc::new(DatabaseFileStore::new(&storage)),
            projects,
            BTreeMap::from([("local".to_string(), operator)]),
            config,
            std::env::temp_dir().join("talos-test-uploads"),
        )
        .unwrap(),
    )
}

pub(crate) async fn test_agent_execution_store() -> Arc<DatabaseSessionStore> {
    test_database_stores().await.0
}

pub(crate) async fn test_database_stores() -> (
    Arc<DatabaseSessionStore>,
    talos_service::AgentNodeService,
    Arc<DatabaseProfileStore>,
) {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let profile_store = Arc::new(DatabaseProfileStore::new(&storage));
    let nodes = talos_service::AgentNodeService::new(Arc::new(
        talos_store::node::DatabaseAgentNodeStore::new(&storage),
    ));
    nodes.register_embedded(true).await.unwrap();
    (
        Arc::new(DatabaseSessionStore::new(storage).await.unwrap()),
        nodes,
        profile_store,
    )
}

pub(crate) async fn test_session_store() -> (
    Arc<DatabaseSessionStore>,
    talos_service::AgentNodeService,
    Arc<DatabaseProfileStore>,
) {
    let (store, nodes, profile_store) = test_database_stores().await;
    store
        .insert_session_record(&SessionRecord {
            session_kind: talos_types::SessionKind::Standard,
            id: "mock-session".to_string(),
            agent_id: "default".to_string(),
            execution_node_id: "embedded".to_string(),
            tree_identity: SessionTreeIdentity::Primary,
            workspace_id: "default".to_string(),
            title: "Untitled Session".to_string(),
            user_id: "static-token".to_string(),
            source_type: SessionSourceType::Http,
            source_provider: SessionSourceProvider::Http,
            channel_id: Some("test-channel".to_string()),
            thread_id: None,
            environment: None,
            created_at: 0,
            last_activity: 0,
            message_count: 1,
            latest_turn_seq: 0,
            memory_processed_until_event_seq: 0,
            usage: talos_types::SessionUsage {
                tokens: TokenUsage {
                    input_tokens: 100,
                    output_tokens: 20,
                    total_tokens: 120,
                    ..TokenUsage::default()
                },
                context: talos_types::ContextUsage::new(80, 128_000, 120_000, 3),
            },
            conf: talos_types::SessionConf {
                model_selection: Some(talos_types::ModelSelection::without_reasoning(
                    talos_types::ModelRef {
                        provider: "bailian".to_string(),
                        id: "qwen-plus".to_string(),
                    },
                )),
                ..talos_types::SessionConf::default()
            },
            project_id: None,
            current_directory: None,
            pinned: false,
        })
        .await
        .unwrap();
    (store, nodes, profile_store)
}

pub(crate) struct WorkerFixture {
    pub events: Vec<CanonicalAgentEvent>,
    pub continuation: Option<talos_agent_api::AgentContinuationRef>,
}

pub(crate) async fn running_agent_events(session_id: &str, turn_id: &str) -> WorkerFixture {
    let identity = AgentTurnRef::new(session_id, turn_id);
    let (pipeline, _sink, _progress) = AgentEventPipeline::fresh(identity);
    let mut admission = vec![pipeline
        .record(CanonicalAgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .expect("test TurnStarted should be valid")];
    admission.extend(
        pipeline
            .record_user_message(AgentMessage {
                message_id: "message-initial".to_string(),
                turn_id: turn_id.to_string(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: Vec::new(),
                created_at: 1,
                completed_at: Some(1),
            })
            .await
            .expect("test initial User message should be valid"),
    );
    WorkerFixture {
        events: admission,
        continuation: None,
    }
}

pub(crate) async fn waiting_agent_events(
    session_id: &str,
    turn_id: &str,
    action: PendingUserAction,
) -> WorkerFixture {
    let identity = AgentTurnRef::new(session_id, turn_id);
    let (pipeline, sink, mut progress) = AgentEventPipeline::fresh(identity.clone());
    let mut admission = vec![pipeline
        .record(CanonicalAgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .expect("test TurnStarted should be valid")];
    admission.extend(
        pipeline
            .record_user_message(AgentMessage {
                message_id: "message-initial".to_string(),
                turn_id: turn_id.to_string(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: Vec::new(),
                created_at: 1,
                completed_at: Some(1),
            })
            .await
            .expect("test initial User message should be valid"),
    );
    let message = sink
        .start_message(AgentMessageRole::Agent)
        .await
        .expect("test Provider message should start");
    let message_started = progress
        .recv()
        .await
        .expect("test Provider message event should be emitted");
    admission.push(message_started);
    let tool = sink
        .start_block(
            &message,
            AgentMessageBlockContent::ToolCall(AgentToolCall {
                call_id: action.call_id.clone(),
                name: "Tool".to_string(),
                arguments: AgentToolCallArguments::Streaming {
                    json_fragment: "{}".to_string(),
                },
                progress: Vec::new(),
            }),
        )
        .await
        .expect("test Tool block should start");
    let tool_started = progress
        .recv()
        .await
        .expect("test Tool block event should be emitted");
    admission.push(tool_started);
    let mut action = action;
    action.item_id = Some(tool.block_id().to_string());
    let waiting = pipeline
        .record(CanonicalAgentEventPayload::WaitingForInput(
            AgentPendingInput::UserAction { action },
        ))
        .await
        .expect("test waiting event should be valid");
    admission.push(waiting);
    WorkerFixture {
        events: admission,
        continuation: Some(talos_agent_api::AgentContinuationRef {
            opaque_id: "continuation-test".into(),
        }),
    }
}

pub(crate) async fn mock_provider_turn(
    params: talos_agent::SessionTurnParams,
    worker: Arc<talos_agent_store::WorkerExecutionStore>,
) -> TalosResult<talos_agent::SessionTurnResult> {
    let identity = params.context.identity();
    let checkpoint = if params.continuation.is_some() {
        worker.checkpoint(&identity).await?
    } else {
        None
    };
    let resumed_lifecycles = checkpoint
        .as_ref()
        .map(|checkpoint| {
            checkpoint
                .messages
                .iter()
                .filter(|message| message.status == AgentMessageStatus::InProgress)
                .map(|message| {
                    (
                        message.message_id.clone(),
                        message
                            .blocks
                            .iter()
                            .filter(|block| {
                                matches!(
                                    block.status,
                                    AgentMessageBlockStatus::Running
                                        | AgentMessageBlockStatus::WaitingForInput
                                )
                            })
                            .map(|block| block.block_id.clone())
                            .collect::<Vec<_>>(),
                    )
                })
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    let sink = params.events;
    for (message_id, block_ids) in resumed_lifecycles {
        let resumed_message = sink.resume_message(&message_id)?;
        for block_id in block_ids {
            let resumed_block = sink.resume_block(&message_id, &block_id)?;
            sink.complete_block(&resumed_block, AgentMessageBlockStatus::Completed)
                .await?;
        }
        sink.complete_message(&resumed_message, AgentMessageStatus::Completed)
            .await?;
    }
    let message = sink.start_message(AgentMessageRole::Agent).await?;
    let assistant = sink
        .start_block(
            &message,
            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                phase: AgentAssistantTextPhase::FinalAnswer,
                text: String::new(),
            }),
        )
        .await?;
    sink.append_block_delta(
        &assistant,
        AgentMessageBlockDeltaContent::Text("stream only content".to_string()),
    )
    .await?;
    sink.complete_block(&assistant, AgentMessageBlockStatus::Completed)
        .await?;
    let tool = sink
        .start_block(
            &message,
            AgentMessageBlockContent::ToolCall(AgentToolCall {
                call_id: "call-1".to_string(),
                name: "Bash".to_string(),
                arguments: AgentToolCallArguments::Streaming {
                    json_fragment: String::new(),
                },
                progress: Vec::new(),
            }),
        )
        .await?;
    sink.append_block_delta(
        &tool,
        AgentMessageBlockDeltaContent::ToolCallArguments(AgentToolCallArgumentsDelta {
            json_fragment: "{}".to_string(),
        }),
    )
    .await?;
    sink.append_block_delta(
        &tool,
        AgentMessageBlockDeltaContent::ToolProgress(AgentToolProgress {
            kind: TalosToolProgressKind::Status,
            text: "execution started".to_string(),
            occurred_at: chrono::Utc::now().timestamp(),
        }),
    )
    .await?;
    sink.complete_block(&tool, AgentMessageBlockStatus::Completed)
        .await?;
    sink.complete_message(&message, AgentMessageStatus::Completed)
        .await?;
    sink.update_metrics(AgentRunMetrics::default()).await?;
    Ok(talos_agent::SessionTurnResult::Completed {
        stop_reason: AgentStopReason::EndTurn,
    })
}
