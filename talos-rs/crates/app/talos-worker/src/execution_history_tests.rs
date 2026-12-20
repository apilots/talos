use super::*;
use agent_protocol::{
    AgentExecutionCommand, AgentExecutionSettlement, AgentInputParams, AgentRunCheckpoint,
    AgentSessionContext,
};
use talos_agent_api::{
    AgentEvent, AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus, AgentRunMetrics, AgentStopReason, AgentTurnCompleted,
    AgentTurnRef, AgentTurnStarted, AgentUserContent,
};
use talos_error::ErrorCode;

pub(crate) fn completed_message_events(
    identity: &AgentTurnRef,
    message: &AgentMessage,
    after_sequence: u64,
) -> Vec<AgentEvent> {
    let mut started = message.clone();
    started.status = AgentMessageStatus::InProgress;
    started.completed_at = None;
    started.blocks.clear();
    let mut payloads = vec![AgentEventPayload::MessageStarted(
        talos_agent_api::AgentMessageStarted { message: started },
    )];
    for block in &message.blocks {
        let mut started = block.clone();
        started.status = AgentMessageBlockStatus::Running;
        started.completed_at = None;
        payloads.extend([
            AgentEventPayload::MessageBlockStarted(talos_agent_api::AgentMessageBlockStarted {
                message_id: message.message_id.clone(),
                block: started,
            }),
            AgentEventPayload::MessageBlockCompleted(talos_agent_api::AgentMessageBlockCompleted {
                message_id: message.message_id.clone(),
                block: block.clone(),
            }),
        ]);
    }
    payloads.push(AgentEventPayload::MessageCompleted(message.clone()));
    payloads
        .into_iter()
        .enumerate()
        .map(|(index, payload)| AgentEvent {
            identity: identity.clone(),
            sequence: after_sequence + index as u64 + 1,
            occurred_at: message.created_at,
            payload,
        })
        .collect()
}

pub(crate) async fn admit_turn(
    store: &WorkerExecutionStore,
    scope: &AgentSessionContext,
    index: usize,
    bytes: usize,
    terminal: bool,
) {
    admit_turn_with_input(
        store,
        scope,
        index,
        bytes,
        terminal,
        AgentUserContent::Text {
            text: "inspect local results".into(),
        },
    )
    .await;
}

pub(crate) async fn admit_turn_with_input(
    store: &WorkerExecutionStore,
    scope: &AgentSessionContext,
    index: usize,
    bytes: usize,
    terminal: bool,
    input: AgentUserContent,
) {
    let identity = AgentTurnRef::new(&scope.session_id, format!("turn-{index}"));
    let message = AgentMessage {
        message_id: format!("message-{index}"),
        turn_id: identity.turn_id.clone(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: vec![AgentMessageBlock {
            block_id: format!("block-{index}"),
            status: AgentMessageBlockStatus::Completed,
            content: AgentMessageBlockContent::UserContent(input),
            started_at: 1,
            completed_at: Some(1),
        }],
        created_at: 1,
        completed_at: Some(1),
    };
    let command = AgentExecutionCommand::Input {
        params: Box::new(AgentInputParams {
            agent_id: scope.agent_id.clone(),
            identity: identity.clone(),
            input: message.clone(),
            command: None,
        }),
    };
    let mut checkpoint = AgentRunCheckpoint {
        last_sequence: 1,
        messages: vec![
            message.clone(),
            AgentMessage {
                message_id: format!("tool-message-{index}"),
                turn_id: identity.turn_id.clone(),
                role: AgentMessageRole::Tool,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: format!("tool-result-{index}"),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::ToolResult(
                        talos_agent_api::AgentToolResult {
                            metrics: None,
                            call_id: format!("tool-{index}"),
                            tool_name: "read_file".into(),
                            content: vec![talos_types::TalosContentItem::Text {
                                text: "x".repeat(bytes),
                            }],
                            is_error: false,
                        },
                    ),
                    started_at: 1,
                    completed_at: Some(1),
                }],
                created_at: 1,
                completed_at: Some(1),
            },
        ],
        metrics: AgentRunMetrics::default(),
    };
    let mut events = vec![AgentEvent {
        identity: identity.clone(),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    }];
    for message in &checkpoint.messages {
        events.extend(completed_message_events(
            &identity,
            message,
            checkpoint.last_sequence,
        ));
        checkpoint.last_sequence = events.last().unwrap().sequence;
    }
    store
        .admit(scope, &command, events, &checkpoint)
        .await
        .unwrap();
    if terminal {
        checkpoint.last_sequence += 1;
        store
            .append(
                scope,
                vec![AgentEvent {
                    identity,
                    sequence: checkpoint.last_sequence,
                    occurred_at: 2,
                    payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                        stop_reason: AgentStopReason::EndTurn,
                    }),
                }],
                &checkpoint,
                Some(AgentExecutionSettlement::Finished {
                    missing_registration: None,
                    memory_usage: Vec::new(),
                    metrics: AgentRunMetrics::default(),
                }),
            )
            .await
            .unwrap();
    }
}
pub(crate) fn scope() -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        agent_id: "agent-1".into(),
        session_id: "session-1".into(),
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "default".into(),
            user_id: "alice".into(),
            root: "/tmp/worker-history".into(),
        },
    }
}

#[tokio::test]
async fn history_larger_than_rpc_limit_loads_locally_with_configured_window_order() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    for index in 0..12 {
        admit_turn(&store, &scope(), index, 400_000, true).await;
    }
    let history = WorkerExecutionHistory(store.clone());
    let all = history
        .read(SessionHistoryReadParams {
            session_id: "session-1".into(),
            window: SessionHistoryWindow::Latest,
            limit: 12,
            message_limit: 64,
            exclude_delivery_inputs: false,
        })
        .await
        .unwrap();
    assert_eq!(all.len(), 12);
    assert!(
        serde_json::to_vec(&all.iter().map(|window| &window.turn).collect::<Vec<_>>())
            .unwrap()
            .len()
            > 4 * 1024 * 1024
    );
    let latest = history
        .read(SessionHistoryReadParams {
            session_id: "session-1".into(),
            window: SessionHistoryWindow::Latest,
            limit: 2,
            message_limit: 64,
            exclude_delivery_inputs: false,
        })
        .await
        .unwrap();
    assert_eq!(
        latest
            .iter()
            .map(|turn| turn.turn.identity.turn_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-10", "turn-11"]
    );
    let oldest = history
        .read(SessionHistoryReadParams {
            session_id: "session-1".into(),
            window: SessionHistoryWindow::OldestAfter {
                completed_event_seq: all[1].turn.completed_event_seq,
            },
            limit: 2,
            message_limit: 64,
            exclude_delivery_inputs: false,
        })
        .await
        .unwrap();
    assert_eq!(
        oldest
            .iter()
            .map(|turn| turn.turn.identity.turn_id.as_str())
            .collect::<Vec<_>>(),
        vec!["turn-2", "turn-3"]
    );
    use talos_agent_kernel::{
        SessionPromptContextConfig, SessionPromptContextSource, SessionPromptRecentWindow,
    };
    let source = talos_agent_provider_kernel::KernelSessionPromptContextSource::new(
        Arc::new(history.clone()),
        Arc::new(talos_agent_provider_kernel::FileKernelSessionArtifactStore),
        directory.path().to_owned(),
        "session-1".into(),
    );
    for window in [
        SessionPromptRecentWindow::Latest,
        SessionPromptRecentWindow::OldestUncovered,
    ] {
        let projected = source
            .load(SessionPromptContextConfig {
                source_message_limit: None,
                compact_cursor: None,
                recent_window: window,
                recent_messages_limit: 12,
                recent_tool_results_limit: 12,
                recent_tool_exchanges_limit: 12,
                tool_output_max_chars: 1_000,
                tool_exchange_max_chars: 1_000,
                include_summary: false,
                summary_recent_count: 0,
                summary_max_chars: 1_000,
                exclude_delivery_inputs: false,
            })
            .await
            .unwrap();
        assert!(serde_json::to_vec(&projected).unwrap().len() < 64 * 1024);
    }
    history
        .advance_processed_until_event_seq(
            "session-1",
            0,
            all.last().unwrap().turn.completed_event_seq as u64,
        )
        .await
        .unwrap();
    assert_eq!(
        history
            .processed_until_event_seq("session-1")
            .await
            .unwrap(),
        all.last().unwrap().turn.completed_event_seq as u64
    );
}

#[tokio::test]
async fn worker_restart_settles_only_its_own_unfinished_execution() {
    let directory = tempfile::tempdir().unwrap();
    let store = WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
        .await
        .unwrap();
    admit_turn(&store, &scope(), 0, 10, false).await;
    store.recover_interrupted().await.unwrap();
    let terminal = store.terminal_events("session-1", None, 256).await.unwrap();
    assert!(
        matches!(&terminal[0].1.payload,AgentEventPayload::TurnFailed(failed) if failed.error.code==ErrorCode::Cancelled)
    );
    assert!(store
        .execution_state(&scope())
        .await
        .unwrap()
        .unwrap()
        .active_turn
        .is_none());
}

#[tokio::test]
async fn oversized_persisted_turn_remains_readable_in_local_windows() {
    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let scope = scope();
    admit_turn(&store, &scope, 0, 400_000, false).await;
    let identity = AgentTurnRef::new(&scope.session_id, "turn-0");
    let mut checkpoint = store.checkpoint(&identity).await.unwrap().unwrap();
    checkpoint.metrics.model_rounds = 7;
    let template = checkpoint.messages[1].clone();
    let mut events = Vec::new();
    for index in 0..44 {
        let mut message = template.clone();
        message.message_id = format!("large-message-{index}");
        checkpoint.messages.push(message.clone());
        events.extend(completed_message_events(
            &identity,
            &message,
            checkpoint.last_sequence,
        ));
        checkpoint.last_sequence = events.last().unwrap().sequence;
    }
    checkpoint.last_sequence += 1;
    events.push(AgentEvent {
        identity: identity.clone(),
        sequence: checkpoint.last_sequence,
        occurred_at: 3,
        payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    });
    store
        .append(
            &scope,
            events,
            &checkpoint,
            Some(AgentExecutionSettlement::Finished {
                missing_registration: None,
                memory_usage: Vec::new(),
                metrics: checkpoint.metrics.clone(),
            }),
        )
        .await
        .unwrap();
    assert!(serde_json::to_vec(&checkpoint).unwrap().len() > MAX_LOCAL_HISTORY_BYTES);
    let history = WorkerExecutionHistory(store.clone());
    let terminal_offset = store
        .terminal_events(&scope.session_id, None, 1)
        .await
        .unwrap()[0]
        .0;
    let latest = history
        .read(SessionHistoryReadParams {
            session_id: scope.session_id.clone(),
            window: SessionHistoryWindow::Latest,
            limit: 1,
            message_limit: 3,
            exclude_delivery_inputs: false,
        })
        .await
        .unwrap();
    let AgentRunResult::Completed(output) = &latest[0].turn.result else {
        panic!("expected completed history")
    };
    assert_eq!(output.metrics, checkpoint.metrics);
    let latest_ids = &latest[0].message_event_sequences;
    assert_eq!(
        latest_ids
            .iter()
            .map(|(id, _)| id.as_str())
            .collect::<Vec<_>>(),
        vec!["large-message-41", "large-message-42", "large-message-43"]
    );
    assert_eq!(latest[0].turn.completed_event_seq, terminal_offset);
    let mut after = 0;
    let mut consumed = Vec::new();
    while after < terminal_offset {
        let windows = history
            .read(SessionHistoryReadParams {
                session_id: scope.session_id.clone(),
                window: SessionHistoryWindow::OldestAfter {
                    completed_event_seq: after,
                },
                limit: 1,
                message_limit: 3,
                exclude_delivery_inputs: false,
            })
            .await
            .unwrap();
        let window = &windows[0];
        assert_eq!(window.turn.completed_event_seq, terminal_offset);
        assert!(window.covered_until_event_seq > after);
        assert!(window
            .message_event_sequences
            .iter()
            .all(|(_, sequence)| *sequence > after));
        consumed.extend(
            window
                .message_event_sequences
                .iter()
                .map(|(id, _)| id.clone()),
        );
        history
            .advance_processed_until_event_seq(
                &scope.session_id,
                after as u64,
                window.covered_until_event_seq as u64,
            )
            .await
            .unwrap();
        after = window.covered_until_event_seq;
    }
    let mut expected = vec!["message-0".to_owned(), "tool-message-0".to_owned()];
    expected.extend((0..44).map(|index| format!("large-message-{index}")));
    assert_eq!(consumed, expected);
    assert_eq!(
        history
            .processed_until_event_seq(&scope.session_id)
            .await
            .unwrap(),
        terminal_offset as u64
    );
    assert!(history
        .read(SessionHistoryReadParams {
            session_id: scope.session_id,
            window: SessionHistoryWindow::OldestAfter {
                completed_event_seq: terminal_offset
            },
            limit: 1,
            message_limit: 3,
            exclude_delivery_inputs: false,
        })
        .await
        .unwrap()
        .is_empty());
}

#[path = "execution_history_budget_tests.rs"]
mod budget_tests;

#[tokio::test]
async fn harness_dream_memory_omits_delivery_turns_while_advancing_coverage() {
    use agent_protocol::{AgentContext, DreamMemoryParams};
    use talos_agent::create_agent_harness;
    use talos_agent_provider_kernel::{
        FileKernelSessionArtifactStore, KernelAgentProvider, KernelAgentProviderParams,
        SkillRootsResolver,
    };
    use talos_llm_provider::{
        ChatRequest, ChatResponse, ChatStream, LlmProvider, LlmProviderRouter,
    };

    struct TestSkills;
    impl SkillRootsResolver for TestSkills {
        fn skill_roots(
            &self,
            kernel_config: &talos_config::AgentKernelConfig,
        ) -> talos_error::TalosResult<talos_skills::SkillRoots> {
            Ok(talos_skills::SkillRoots::from_home(
                &kernel_config.workspace_dir,
            ))
        }
    }

    struct DreamRouter(Arc<std::sync::Mutex<Vec<ChatRequest>>>);
    #[async_trait::async_trait]
    impl LlmProvider for DreamRouter {
        fn name(&self) -> &str {
            "test"
        }
        fn default_model(&self) -> String {
            "dream".into()
        }
        async fn chat(&self, request: ChatRequest) -> talos_error::TalosResult<ChatResponse> {
            let model = request.model.clone();
            self.0.lock().unwrap().push(request);
            Ok(ChatResponse {
                content: r#"{"mode":"maintenance","memory_candidates":[]}"#.into(),
                reasoning: Default::default(),
                model,
                usage: Default::default(),
                finish_reason: Some("stop".into()),
                tool_calls: None,
            })
        }
        async fn stream(&self, _request: ChatRequest) -> talos_error::TalosResult<ChatStream> {
            unreachable!("dream uses chat")
        }
    }
    impl LlmProviderRouter for DreamRouter {
        fn provider_for(
            &self,
            _model: &talos_types::ModelRef,
        ) -> talos_error::TalosResult<Arc<dyn LlmProvider>> {
            Ok(Arc::new(DreamRouter(self.0.clone())))
        }
    }

    async fn admit_run_turn(
        store: &WorkerExecutionStore,
        scope: &AgentSessionContext,
        turn_id: &str,
        message_id: &str,
        text: &str,
        delivery_input: Option<&str>,
    ) {
        let (turn_id, command, msg, events) = if let Some(delivery_id) = delivery_input {
            let talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prepared) = store
                .prepare_delivery_admission(
                    delivery_id,
                    &scope.workspace.user_id,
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
                                id: "model".into(),
                            },
                        ),
                        permission_mode: None,
                    }),
                )
                .await
                .unwrap()
            else {
                panic!("expected Ready from prepare_delivery_admission");
            };
            let identity = AgentTurnRef::new(&scope.session_id, &prepared.turn_id);
            let run_params = prepared.canonical_run_params();
            let msg = run_params.input.clone();
            let command = AgentExecutionCommand::Run {
                params: Box::new(run_params),
            };
            let mut events = vec![AgentEvent {
                identity: identity.clone(),
                sequence: 1,
                occurred_at: prepared.prepared_at,
                payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            }];
            events.extend(completed_message_events(&identity, &msg, 1));
            (prepared.turn_id, command, msg, events)
        } else {
            let identity = AgentTurnRef::new(&scope.session_id, turn_id);
            let msg = AgentMessage {
                message_id: message_id.into(),
                turn_id: turn_id.into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: format!("b-{message_id}"),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                        text: text.into(),
                    }),
                    started_at: 1_784_251_800,
                    completed_at: Some(1_784_251_800),
                }],
                created_at: 1_784_251_800,
                completed_at: Some(1_784_251_800),
            };
            let command = AgentExecutionCommand::Run {
                params: Box::new(agent_protocol::AgentRunParams {
                    subagent_limit: None,
                    command: None,
                    automation_origin: None,
                    delivery_input: None,
                    context: AgentContext {
                        tree_identity: talos_types::SessionTreeIdentity::Primary,
                        history_cursor: None,
                        session: scope.clone(),
                        turn_id: turn_id.into(),
                        project_id: None,
                        working_directory: None,
                        environment: None,
                        model: None,
                        model_selection: talos_types::ModelSelection::without_reasoning(
                            talos_types::ModelRef {
                                provider: "test".into(),
                                id: "model".into(),
                            },
                        ),
                        permission_mode: None,
                    },
                    input: msg.clone(),
                    intent: agent_protocol::AgentRunIntent::Start,
                }),
            };
            let mut events = vec![AgentEvent {
                identity: identity.clone(),
                sequence: 1,
                occurred_at: 1_784_251_800,
                payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            }];
            events.extend(completed_message_events(&identity, &msg, 1));
            (turn_id.to_owned(), command, msg, events)
        };
        let identity = AgentTurnRef::new(&scope.session_id, &turn_id);
        let ckpt = AgentRunCheckpoint {
            last_sequence: events.last().unwrap().sequence,
            messages: vec![msg],
            metrics: Default::default(),
        };
        store.admit(scope, &command, events, &ckpt).await.unwrap();
        let mut done_ckpt = ckpt;
        done_ckpt.last_sequence += 1;
        store
            .append(
                scope,
                vec![AgentEvent {
                    identity,
                    sequence: done_ckpt.last_sequence,
                    occurred_at: 1_784_251_800,
                    payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
                        stop_reason: AgentStopReason::EndTurn,
                    }),
                }],
                &done_ckpt,
                Some(AgentExecutionSettlement::Finished {
                    missing_registration: None,
                    memory_usage: vec![],
                    metrics: Default::default(),
                }),
            )
            .await
            .unwrap();
    }

    let directory = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&directory.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let scope = AgentSessionContext {
        definition: None,
        agent_id: "agent-1".into(),
        session_id: "session-dream".into(),
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "default".into(),
            user_id: "alice".into(),
            root: directory.path().join("ws"),
        },
    };
    let requests = Arc::new(std::sync::Mutex::new(Vec::new()));
    let router: Arc<dyn LlmProviderRouter> = Arc::new(DreamRouter(requests.clone()));
    let mut config = talos_config::Config::default();
    config.agent.inner_model = Some(talos_types::ModelRef {
        provider: "test".into(),
        id: "dream".into(),
    });
    config.llm = serde_json::from_value(serde_json::json!({
        "provider":"test", "model":"dream", "custom_providers":{
            "test":{"name":"Test", "protocol":"chat", "base_url":"http://127.0.0.1:9",
            "models":[{"id":"dream"}]}
        }
    }))
    .unwrap();
    let config_lock = Arc::new(std::sync::RwLock::new(config.clone()));
    let memory_store = Arc::new(
        talos_agent_store::memory::MemoryStore::open(&directory.path().join("memory-index.sqlite"))
            .await
            .unwrap(),
    );
    let memory_service = crate::workspace::MemoryService::new(config.clone(), memory_store)
        .unwrap()
        .with_live_config(config_lock.clone());
    let history = Arc::new(WorkerExecutionHistory(store.clone()));
    let provider = KernelAgentProvider::new(KernelAgentProviderParams {
        agent_id: "agent-1".into(),
        name: "Agent".into(),
        description: "Test".into(),
        llm_provider_router: router.clone(),
        tool_registry: Arc::new(talos_tools::ToolRegistry::default()),
        kernel_config: config.agent.kernel.clone(),
        skill_roots_resolver: Arc::new(TestSkills),
        session_artifact_store: Arc::new(FileKernelSessionArtifactStore),
        session_history_reader: history.clone(),
        memory_progress_store: history,
        dream_memory_store: Arc::new(memory_service),
        user_workspace_memory_reader: Arc::new(crate::workspace::UserWorkspaceMemoryService::new()),
        attachment_reader: Arc::new(crate::rpc_host::tests::UnusedFiles),
        rich_input: vec![
            talos_agent::AgentUserContentKind::SkillSelection,
            talos_agent::AgentUserContentKind::File,
        ],
    })
    .unwrap()
    .with_memory_model(Arc::new({
        let cfg = config_lock.clone();
        let router = router.clone();
        move |messages| {
            let cfg = cfg.clone();
            let router = router.clone();
            Box::pin(async move { crate::builtin_model::chat(&cfg, &router, messages).await })
        }
    }));
    let harness = create_agent_harness(
        "agent-1".into(),
        provider,
        store.clone(),
        Default::default(),
    );

    // Seed Primary session and clear generation 0 so generation 1 starts with ONLY a delivery Turn.
    admit_run_turn(&store, &scope, "turn-seed", "seed-msg", "seed", None).await;
    store.clear(&scope, 0).await.unwrap();

    async fn reserve_dream_delivery(
        store: &WorkerExecutionStore,
        scope: &AgentSessionContext,
        req_id: &str,
        text: &str,
    ) -> String {
        store
            .reserve_delivery(
                &talos_agent_store::WorkerDeliveryReservationRequest {
                    requester: talos_agent_store::WorkerDeliveryRequester::Client {
                        user_id: scope.workspace.user_id.clone(),
                        client_request_id: req_id.into(),
                    },
                    target_session_id: scope.session_id.clone(),
                    input: talos_agent_store::WorkerDeliveryInput::Text { text: text.into() },
                    authorization_boundary: None,
                },
                talos_agent_store::WorkerDeliveryLimits::default(),
            )
            .await
            .unwrap()
            .delivery_id
    }

    // 1. Session with ONLY a delivery Turn: zero model calls, formation=None, progress advances.
    let delivery_only =
        reserve_dream_delivery(&store, &scope, "dream-only", "DELIVERY_ONLY_SECRET").await;
    admit_run_turn(
        &store,
        &scope,
        "turn-only-delivery",
        &delivery_only,
        "DELIVERY_ONLY_SECRET",
        Some(&delivery_only),
    )
    .await;
    let first_terminal = store
        .terminal_events(&scope.session_id, None, 10)
        .await
        .unwrap()
        .last()
        .unwrap()
        .0 as u64;
    let first_dream = harness
        .form_dream_memory(DreamMemoryParams {
            session: scope.clone(),
            after_cursor: None,
        })
        .await
        .unwrap();
    assert!(first_dream.formation.is_none());
    assert_eq!(first_dream.processed_until_seq, first_terminal);
    assert!(requests.lock().unwrap().is_empty());

    // 2. Mixed turns: delivery + user + trailing delivery. Model sees ONLY user turn, coverage advances past trailing delivery.
    let delivery_pre =
        reserve_dream_delivery(&store, &scope, "dream-pre", "PRE_DELIVERY_SECRET").await;
    admit_run_turn(
        &store,
        &scope,
        "turn-delivery-pre",
        &delivery_pre,
        "PRE_DELIVERY_SECRET",
        Some(&delivery_pre),
    )
    .await;
    admit_run_turn(
        &store,
        &scope,
        "turn-user",
        "msg-user",
        "USER_DURABLE_FACT",
        None,
    )
    .await;
    let delivery_post =
        reserve_dream_delivery(&store, &scope, "dream-post", "POST_DELIVERY_SECRET").await;
    admit_run_turn(
        &store,
        &scope,
        "turn-delivery-post",
        &delivery_post,
        "POST_DELIVERY_SECRET",
        Some(&delivery_post),
    )
    .await;
    let last_terminal = store
        .terminal_events(&scope.session_id, None, 10)
        .await
        .unwrap()
        .last()
        .unwrap()
        .0 as u64;
    let second_dream = harness
        .form_dream_memory(DreamMemoryParams {
            session: scope.clone(),
            after_cursor: Some(first_dream.next_cursor),
        })
        .await
        .unwrap();
    let formation = second_dream.formation.unwrap();
    assert_eq!(formation.covers_until_seq, Some(last_terminal));
    assert_eq!(second_dream.processed_until_seq, last_terminal);
    let recorded = requests.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    let prompt_body = &recorded[0].messages[1].content;
    assert!(prompt_body.contains("USER_DURABLE_FACT"));
    assert!(!prompt_body.contains("DELIVERY_ONLY_SECRET"));
    assert!(!prompt_body.contains("PRE_DELIVERY_SECRET"));
    assert!(!prompt_body.contains("POST_DELIVERY_SECRET"));
}
