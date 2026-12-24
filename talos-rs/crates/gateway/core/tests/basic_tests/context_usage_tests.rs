use super::*;
use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use std::sync::atomic::{AtomicUsize, Ordering};
use talos_agent::{AgentHarness, AgentUserContentKind};
use talos_agent_api::{AgentMessageBlockContent, AgentTurnRef, TimelineEventPayload};
use talos_agent_kernel::KernelMemoryProgressStore;
use talos_agent_provider_kernel::{
    empty_skill_roots_resolver, FileKernelSessionArtifactStore, KernelAgentProvider,
    KernelAgentProviderParams,
};
use talos_error::TalosResult;
use talos_llm_provider::{
    ChatRequest, ChatResponse, ChatStream, LlmProvider, LlmProviderRouter, ModelBlockCompleted,
    ModelBlockDelta, ModelBlockStarted, ModelBlockStream, ModelBlockStreamEvent, ModelOutputPhase,
    ReasoningOutput, Usage,
};
use talos_memory::{DreamMemoryFormationStore, MemoryScope};
use talos_service::create_agent_harness;
use talos_tools::{Tool, ToolContext, ToolOutputPayload, ToolRegistry};
use talos_tools_policy::ToolPolicy;
use talos_types::{ModelRef, RecoverTimelineRequest, SessionActiveTurnRequest, SessionGetRequest};
use tokio::sync::mpsc;

const AGENT_ID: &str = "context-usage-agent";
const SESSION_ID: &str = "context-usage-session";

struct EmptyAttachmentReader;

impl AttachmentReader for EmptyAttachmentReader {
    fn read<'a>(
        &'a self,
        _scope: &'a TurnFileScope,
        _file_ids: &'a [String],
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = TalosResult<Vec<ResolvedAttachment>>> + Send + 'a>,
    > {
        Box::pin(async { Ok(Vec::new()) })
    }
}

/// This fixture intentionally executes exactly one fresh Turn; it is not a history implementation.
struct FreshExecutionHistory(Arc<talos_store::SqliteExecutionStore>);
impl talos_agent::SessionHistoryReader for FreshExecutionHistory {
    fn append_supplement(
        &self,
        supplement: talos_agent_api::trajectory::SessionHistorySupplement,
    ) -> talos_agent::AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move { self.0.append_supplement(supplement).await })
    }
    fn read(
        &self,
        params: talos_agent::SessionHistoryReadParams,
    ) -> talos_agent::AgentFuture<'_, TalosResult<Vec<talos_agent::SessionHistoryReadTurn>>> {
        Box::pin(async move {
            assert!(
                self.0
                    .terminal_events(&params.session_id, None, 1)
                    .await?
                    .is_empty(),
                "The context usage fixture must not read a previous Turn."
            );
            Ok(Vec::new())
        })
    }
}
#[async_trait]
impl KernelMemoryProgressStore for FreshExecutionHistory {
    async fn processed_until_event_seq(&self, session_id: &str) -> TalosResult<u64> {
        self.0.memory_progress(session_id).await
    }
    async fn advance_processed_until_event_seq(
        &self,
        session_id: &str,
        expected: u64,
        next: u64,
    ) -> TalosResult<()> {
        self.0
            .advance_memory_progress(session_id, expected, next)
            .await
    }
}

struct StaticProviderRouter {
    provider: Arc<dyn LlmProvider>,
}

impl LlmProviderRouter for StaticProviderRouter {
    fn provider_for(&self, _model_ref: &ModelRef) -> TalosResult<Arc<dyn LlmProvider>> {
        Ok(self.provider.clone())
    }
}

#[derive(Default)]
struct TwoRoundProvider {
    round: AtomicUsize,
}

#[async_trait]
impl LlmProvider for TwoRoundProvider {
    fn name(&self) -> &str {
        "context-usage-test"
    }

    fn default_model(&self) -> String {
        "claude-3-5-sonnet".to_string()
    }

    async fn chat(&self, request: ChatRequest) -> TalosResult<ChatResponse> {
        Ok(ChatResponse {
            content: "Context usage test".to_string(),
            reasoning: ReasoningOutput::default(),
            model: request.model,
            usage: Usage::default(),
            finish_reason: Some("stop".to_string()),
            tool_calls: None,
        })
    }

    async fn stream(&self, _request: ChatRequest) -> TalosResult<ChatStream> {
        unreachable!("streamed integration test should use model block streaming")
    }

    async fn stream_model_blocks(&self, _request: ChatRequest) -> TalosResult<ModelBlockStream> {
        let round = self.round.fetch_add(1, Ordering::SeqCst);
        let events = if round == 0 {
            vec![
                ModelBlockStreamEvent::BlockStarted(ModelBlockStarted::tool_call(
                    0,
                    Some("call-1".to_string()),
                    Some("echo_usage".to_string()),
                )),
                ModelBlockStreamEvent::BlockDelta {
                    model_item_id: "tool_call_0".to_string(),
                    delta: ModelBlockDelta::ToolArguments {
                        delta: "{\"message\":\"ping\"}".to_string(),
                    },
                },
                ModelBlockStreamEvent::BlockCompleted(ModelBlockCompleted {
                    model_item_id: "tool_call_0".to_string(),
                }),
                ModelBlockStreamEvent::Done {
                    finish_reason: Some("tool_calls".to_string()),
                    usage: Some(Usage {
                        prompt_tokens: 50,
                        completion_tokens: 20,
                        total_tokens: 70,
                        ..Usage::default()
                    }),
                },
            ]
        } else {
            vec![
                ModelBlockStreamEvent::BlockStarted(ModelBlockStarted::assistant_text(
                    None,
                    ModelOutputPhase::FinalAnswer,
                )),
                ModelBlockStreamEvent::BlockDelta {
                    model_item_id: "assistant_text".to_string(),
                    delta: ModelBlockDelta::AssistantText {
                        delta: "done".to_string(),
                    },
                },
                ModelBlockStreamEvent::BlockCompleted(ModelBlockCompleted {
                    model_item_id: "assistant_text".to_string(),
                }),
                ModelBlockStreamEvent::Done {
                    finish_reason: Some("stop".to_string()),
                    usage: Some(Usage {
                        prompt_tokens: 90,
                        completion_tokens: 20,
                        total_tokens: 110,
                        ..Usage::default()
                    }),
                },
            ]
        };
        let (tx, rx) = mpsc::channel(events.len());
        tokio::spawn(async move {
            for event in events {
                tx.send(Ok(event)).await.expect("model event receiver open");
            }
        });
        Ok(ModelBlockStream::new(rx))
    }
}

struct EchoTool;

#[async_trait]
impl Tool for EchoTool {
    fn name(&self) -> &str {
        "echo_usage"
    }

    fn description(&self) -> &str {
        "Return a deterministic integration-test result"
    }

    fn parameters_schema(&self) -> Option<serde_json::Value> {
        Some(serde_json::json!({
            "type": "object",
            "properties": { "message": { "type": "string" } }
        }))
    }

    async fn execute_payload(
        &self,
        _input: serde_json::Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        Ok(ToolOutputPayload::success_text("echo:ping".to_string()))
    }
}

struct NoopMemoryWriter;

impl DreamMemoryFormationStore for NoopMemoryWriter {
    fn read_day<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        date: talos_memory::DreamMemoryDate,
    ) -> std::pin::Pin<
        Box<
            dyn std::future::Future<Output = TalosResult<talos_memory::DreamMemoryDaySnapshot>>
                + Send
                + 'a,
        >,
    > {
        Box::pin(async move {
            Ok(talos_memory::DreamMemoryDaySnapshot::new(
                date,
                talos_memory::DreamMemoryDayRevision::Missing,
                Vec::new(),
            ))
        })
    }

    fn write<'a>(
        &'a self,
        _scope: &'a MemoryScope,
        _request: talos_memory::DreamMemoryWriteRequest,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = TalosResult<()>> + Send + 'a>> {
        Box::pin(async { Ok(()) })
    }
}

fn build_agent(
    config: &TalosConfig,
    journal: Arc<talos_store::SqliteExecutionStore>,
) -> Arc<dyn AgentHarness> {
    let registry = Arc::new(ToolRegistry::new_with_policy(ToolPolicy::allow_list(vec![
        "echo_usage",
    ])));
    registry.register(Arc::new(EchoTool));
    let provider_router: Arc<dyn LlmProviderRouter> = Arc::new(StaticProviderRouter {
        provider: Arc::new(TwoRoundProvider::default()),
    });
    let user_workspace_memory =
        Arc::new(talos_service::workspace::UserWorkspaceMemoryService::new());
    let history = Arc::new(FreshExecutionHistory(journal.clone()));
    let definition = talos_agent::AgentDefinitionLoader::load(&config.agent)
        .unwrap()
        .pop()
        .unwrap();
    let provider = KernelAgentProvider::new(KernelAgentProviderParams {
        agent_id: definition.id.clone(),
        name: definition.name.clone(),
        description: definition.description.clone(),
        llm_provider_router: provider_router,
        tool_registry: registry,
        kernel_config: config.agent.kernel.clone(),
        skill_roots_resolver: empty_skill_roots_resolver(),
        session_artifact_store: Arc::new(FileKernelSessionArtifactStore),
        session_history_reader: history.clone(),
        memory_progress_store: history,
        dream_memory_store: Arc::new(NoopMemoryWriter),
        user_workspace_memory_reader: user_workspace_memory,
        attachment_reader: Arc::new(EmptyAttachmentReader),
        rich_input: vec![AgentUserContentKind::File],
    })
    .expect("integration Provider should build");
    create_agent_harness(
        AGENT_ID.to_string(),
        provider,
        journal,
        talos_agent::AgentHarnessServices {
            binding: Some(talos_agent::AgentHarnessBinding {
                definition: Arc::new(std::sync::RwLock::new(definition)),
                config: Arc::new(std::sync::RwLock::new(config.clone())),
            }),
            ..Default::default()
        },
    )
}

#[tokio::test]
async fn multi_round_usage_persists_the_last_request_context_through_session_get() {
    let workspace_root = tempfile::tempdir().expect("test Workspace should be created");
    let mut config = test_config();
    config.agent.agents = vec![talos_config::AgentDefinitionConfig {
        id: AGENT_ID.into(),
        name: "Context Usage Agent".into(),
        description: Some("Context usage integration test agent".into()),
        ..Default::default()
    }];
    config.workspaces.definitions = vec![talos_config::WorkspaceDefinition::new(
        "default",
        workspace_root.path(),
    )];
    let workspace = config
        .resolve_workspace("default", "user-1")
        .expect("test user Workspace should resolve");
    std::fs::create_dir_all(&workspace.root).expect("test user Workspace should be created");
    config.agent.kernel.prompt.bootstrap.enabled = false;
    config.agent.kernel.prompt.window.compaction_buffer_tokens = 8;
    config.agent.kernel.prompt.window.reserved_output_tokens =
        talos_config::ReservedOutputPolicy::Fixed { tokens: 32 };
    let journal = Arc::new(
        talos_store::SqliteExecutionStore::open(&workspace_root.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let storage = Arc::new(talos_storage::SqliteStorage::from_pool(
        talos_store::test_fixtures::pool(&journal).clone(),
    ));
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let agent = build_agent(&config, journal.clone());
    let coordinator =
        test_execution_coordinator(&config, &storage, store.clone(), AGENT_ID, agent, journal)
            .await;
    let gateway = test_gateway_with_coordinator(
        config,
        storage,
        store,
        coordinator as Arc<dyn AgentCoordinator>,
    )
    .await;
    let actor = Actor::regular("user-1");

    let started = gateway
        .start_turn(
            &actor,
            super::request_source(),
            StartTurnRequest {
                agent_id: None,
                git_placement: None,
                node_id: None,
                session_id: SESSION_ID.to_string(),
                input: AgentUserInput {
                    content: vec![AgentUserContent::Text {
                        text: "Use the tool, then answer.".to_string(),
                    }],
                },
                model_selection: None,
                user_permission_mode: None,
                project_id: None,
                current_directory: None,
                client_request_id: None,
            },
            None,
        )
        .await
        .expect("turn should start");

    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let active = gateway
                .get_active_turn(
                    &actor,
                    SessionActiveTurnRequest {
                        session_id: SESSION_ID.to_string(),
                    },
                )
                .await
                .expect("active turn should be readable");
            if active.active_turn.is_none() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("turn should complete");
    let recovery = gateway
        .recover_timeline(
            &actor,
            RecoverTimelineRequest {
                session_id: SESSION_ID.to_string(),
                after_event_id: None,
                replay_limit: Some(100),
            },
        )
        .await
        .expect("terminal Timeline should be readable");
    let identity = AgentTurnRef::new(&started.session_id, &started.turn_id);
    let facts: Vec<_> = recovery
        .replay
        .events
        .iter()
        .filter_map(|event| match &event.event {
            TimelineEventPayload::Agent(event) if event.identity == identity => {
                Some(&event.payload)
            }
            _ => None,
        })
        .collect();
    let terminals: Vec<_> = facts
        .iter()
        .copied()
        .filter(|fact| fact.is_terminal())
        .collect();
    assert_eq!(
        terminals,
        vec![&AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: talos_agent_api::AgentStopReason::EndTurn,
        })]
    );
    let tool_results: Vec<_> = facts
        .iter()
        .filter_map(|fact| match fact {
            AgentEventPayload::MessageCompleted(message) => Some(&message.blocks),
            _ => None,
        })
        .flatten()
        .filter_map(|block| match &block.content {
            AgentMessageBlockContent::ToolResult(result) => Some((
                result.call_id.as_str(),
                result.tool_name.as_str(),
                result.content.clone(),
                result.is_error,
            )),
            _ => None,
        })
        .collect();
    assert_eq!(
        tool_results,
        vec![(
            "call-1",
            "echo_usage",
            vec![talos_types::TalosContentItem::Text {
                text: "echo:ping".to_string(),
            }],
            false,
        )]
    );

    let session = gateway
        .get_session(
            &actor,
            SessionGetRequest {
                passive: false,
                session_id: SESSION_ID.to_string(),
                include_agent_identity: false,
            },
        )
        .await
        .expect("completed session should be readable")
        .session;
    assert_eq!(session.agent_id, None);
    let with_identity = gateway
        .get_session(
            &actor,
            SessionGetRequest {
                passive: false,
                session_id: SESSION_ID.to_string(),
                include_agent_identity: true,
            },
        )
        .await
        .unwrap()
        .session;
    let mut expected_with_identity = session.clone();
    expected_with_identity.agent_id = Some(AGENT_ID.into());
    assert_eq!(with_identity, expected_with_identity);
    assert_eq!(session.usage.tokens.total_tokens, 180);
    let context = session
        .usage
        .context
        .expect("completed session should expose context usage");
    assert_eq!(
        Some(context.clone()),
        talos_types::ContextUsage::new(110, 32_768, 32_728, context.measured_at)
    );
}
