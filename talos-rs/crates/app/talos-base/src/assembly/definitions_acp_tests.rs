use agent_protocol::{
    AgentDefinitionCreateParams, AgentDefinitionDeleteParams, EnvironmentContext, ModelListParams,
};
#[cfg(any(
    feature = "acp-codex",
    feature = "acp-claude",
    feature = "acp-antigravity",
    feature = "acp-pi"
))]
use agent_protocol::{AgentRunParams, AgentSessionContext};
use talos_config::{
    AgentDefinitionConfig, AgentProviderConfig, AgentWorkspaceScope, YamlConfigStore,
};
use talos_error::ErrorCode;
#[cfg(feature = "acp-codex")]
use talos_service::agents::RuntimeAgentFactory;
use talos_types::AgentProviderKind;
#[cfg(feature = "acp-codex")]
use talos_types::AgentProviderUnavailableReason as Reason;

#[cfg(any(
    feature = "acp-codex",
    feature = "acp-claude",
    feature = "acp-antigravity",
    feature = "acp-pi"
))]
use crate::assembly::{
    factory::default_provider_command, runtime_tests::UnusedFiles, SessionResources,
};
use crate::assembly::{runtime_tests::build_execution_runtime_with_path, ExecutionRuntime};

fn context() -> EnvironmentContext {
    EnvironmentContext {
        user_id: "owner".into(),
        username: None,
        workspace_id: None,
    }
}

async fn build_execution_runtime(home: &std::path::Path) -> ExecutionRuntime {
    build_execution_runtime_with_path(home, Vec::new()).await
}

fn create() -> AgentDefinitionCreateParams {
    AgentDefinitionCreateParams {
        agent_id: "agent-id".into(),
        name: "Reviewer".into(),
        enabled: true,
        description: "Review code".into(),
        provider_kind: AgentProviderKind::Kernel,
    }
}

#[cfg(any(
    feature = "acp-codex",
    feature = "acp-antigravity",
    feature = "acp-pi",
    feature = "acp-claude"
))]
fn run(
    execution: &ExecutionRuntime,
    bound_agent_id: Option<&str>,
    session_id: &str,
) -> AgentRunParams {
    use talos_agent_api::*;
    let config = execution.config();
    let config = config.read().unwrap();
    let (session_id, personal, provider_kind) = match bound_agent_id {
        Some(agent_id) => {
            let definition = execution
                .agent_definitions()
                .read_definition(agent_id)
                .unwrap();
            let sid = definition
                .conversation_session_id
                .as_deref()
                .unwrap_or(session_id)
                .to_owned();
            (
                sid,
                definition.conversation_session_id.is_some(),
                definition.provider_kind,
            )
        }
        None => (session_id.to_owned(), false, AgentProviderKind::Kernel),
    };
    let scope = AgentSessionContext {
        session_kind: if personal {
            talos_types::SessionKind::Primary
        } else {
            talos_types::SessionKind::Standard
        },
        provider_kind,
        bound_agent_id: bound_agent_id.map(str::to_owned),
        session_id,
        definition: None,
        workspace: config.resolve_workspace("default", "owner").unwrap(),
    };
    let mut params = talos_service::test_support::config::run_params(&config, scope, "message-1");
    if !personal {
        params.context.working_directory = Some(config.talos_paths().talos_home.join("project"));
    }
    params.input.blocks.push(AgentMessageBlock {
        block_id: "text-1".into(),
        status: AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::UserContent(talos_types::AgentUserContent::Text {
            text: "Check the workspace".into(),
        }),
        started_at: 1,
        completed_at: Some(1),
    });
    params
}

#[tokio::test]
async fn kernel_catalog_uses_published_defaults_before_and_after_agent_creation() {
    use talos_config::{
        AgentProviderDefaults, ModelRef, ReasoningEffort, ToolUserPermissionModeConfig,
    };
    use talos_types::{ModelSelection, UserPermissionMode};

    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let definitions = execution.agent_definitions();
    let environment = execution.environment();
    let mut candidate = execution.config().read().unwrap().clone();
    let model = ModelRef {
        provider: candidate.llm.provider.clone(),
        id: "alternate".into(),
    };
    let mut alternate = candidate.llm.anthropic.models[0].clone();
    alternate.id = model.id.clone();
    alternate.reasoning = true;
    alternate.reasoning_effort = ReasoningEffort::High;
    candidate.llm.anthropic.models.push(alternate);
    candidate.agent.providers.insert(
        AgentProviderKind::Kernel,
        AgentProviderDefaults {
            model: Some(model.clone()),
            reasoning_effort: None,
            permission_mode: Some(ToolUserPermissionModeConfig::AskForApproval),
        },
    );
    definitions.prepare_config(candidate).unwrap().publish();
    let list = |agent_id, provider_kind| {
        environment.list_models(
            context(),
            ModelListParams {
                agent_id,
                provider_kind,
                refresh: false,
            },
        )
    };
    let preview = list(None, Some(AgentProviderKind::Kernel)).await.unwrap();
    assert_eq!(
        preview.default_model_selection,
        ModelSelection::without_reasoning(model)
    );
    assert_eq!(
        preview.default_permission_mode,
        Some(UserPermissionMode::AskForApproval)
    );
    assert_eq!(list(None, None).await.unwrap(), preview);
    assert!(list(Some("default".into()), None).await.is_err());
    assert!(
        list(Some("agent-id".into()), Some(AgentProviderKind::Kernel))
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest)
    );

    let created = definitions.create(context(), create()).await.unwrap();
    assert_eq!(
        list(Some(created.agent_id.clone()), None).await.unwrap(),
        preview
    );
    let mut candidate = execution.config().read().unwrap().clone();
    let mut kernel = candidate.agent.kernel.clone();
    kernel.tools.sandbox_policy.user_permission_mode = ToolUserPermissionModeConfig::ApproveForMe;
    candidate.agent.agents[0].provider = Some(AgentProviderConfig::Kernel {
        kernel: Box::new(kernel),
    });
    definitions
        .prepare_config(candidate.clone())
        .unwrap()
        .publish();
    let bound = definitions.read_definition(&created.agent_id).unwrap();
    assert_eq!(
        list(Some(bound.agent_id.clone()), None).await.unwrap(),
        preview
    );

    candidate.agent.providers.clear();
    let original = talos_types::resolve_default_model_selection(&candidate.llm).unwrap();
    definitions.prepare_config(candidate).unwrap().publish();
    let inherited = list(Some(bound.agent_id.clone()), None).await.unwrap();
    assert_eq!(inherited.default_model_selection, original);
    assert_eq!(
        inherited.default_permission_mode,
        Some(UserPermissionMode::ApproveForMe)
    );
    assert_eq!(definitions.read_definition(&bound.agent_id).unwrap(), bound);
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn default_launch_definitions_follow_provider_availability_without_rewriting_yaml() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let config_guard = execution.config();
    let cfg = config_guard.read().unwrap().clone();
    let store = YamlConfigStore::with_env_path(cfg.source_path(), cfg.talos_paths().env_file);
    let definition = AgentDefinitionConfig {
        id: "external".into(),
        name: "External".into(),
        workspace_scope: AgentWorkspaceScope::Agent,
        conversation_session_id: Some("external-session".into()),
        provider: Some(AgentProviderConfig::Codex {
            launch: Default::default(),
        }),
        ..Default::default()
    };
    store
        .save_agent_definition(&[], 0, Some(&definition))
        .unwrap();
    let config_path = cfg.source_path().to_owned();
    drop(cfg);
    let original = std::fs::read(&config_path).unwrap();
    execution.shutdown().await.unwrap();
    drop(execution);

    let execution = build_execution_runtime(home.path()).await;
    let definition = execution
        .agent_definitions()
        .read_definition("external")
        .unwrap();
    assert_eq!(definition.provider_kind, AgentProviderKind::Codex);
    assert_eq!(std::fs::read(&config_path).unwrap(), original);
    #[cfg(not(feature = "acp-codex"))]
    assert!(execution
        .harnesses
        .harness(&talos_agent::ProviderInstanceKey::Agent("external".into()))
        .err()
        .unwrap()
        .is_code(ErrorCode::ResourceNotFound));
    let environment = execution.environment();
    let inventory = environment.list_agent_definitions(context()).await.unwrap();
    let observed = inventory
        .data
        .iter()
        .find(|observed| observed.agent_id == "external")
        .unwrap();
    assert!(observed.enabled);
    let providers = environment.list_agent_providers(context()).await.unwrap();
    let available = providers
        .data
        .iter()
        .find(|provider| provider.provider_kind == AgentProviderKind::Codex)
        .unwrap()
        .available;
    #[cfg(not(feature = "acp-codex"))]
    assert!(!available);
    #[cfg(feature = "acp-codex")]
    assert_eq!(
        available,
        talos_agent_provider_acp::provisioning::CODEX
            .discover(home.path(), &execution.definition_factory.provider_env)
            .is_none()
    );
    assert_eq!(definition.provider_available, available);
    assert_eq!(observed.provider_available, available);
    let mut create = create();
    create.provider_kind = AgentProviderKind::Codex;
    let result = environment.create_agent_definition(context(), create).await;
    if available {
        assert!(result.unwrap().provider_available);
    } else {
        assert!(result.unwrap_err().is_code(ErrorCode::ProviderUnavailable));
        assert_eq!(std::fs::read(&config_path).unwrap(), original);
        for (agent_id, provider_kind) in [
            (None, Some(AgentProviderKind::Codex)),
            (Some("external".into()), None),
        ] {
            let error = environment
                .list_models(
                    context(),
                    ModelListParams {
                        agent_id,
                        provider_kind,
                        refresh: false,
                    },
                )
                .await
                .unwrap_err();
            assert!(error.is_code(ErrorCode::ProviderUnavailable));
        }
    }
    environment
        .delete_agent_definition(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: definition.agent_id,
                expected_definition_revision: definition.definition_revision,
            },
        )
        .await
        .unwrap();
    execution.shutdown().await.unwrap();
}

#[cfg(any(
    feature = "acp-codex",
    feature = "acp-antigravity",
    feature = "acp-pi",
    feature = "acp-claude"
))]
#[tokio::test]
async fn external_definitions_share_execution_admission_and_keep_their_native_session() {
    use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
    use talos_agent::AgentFuture;
    use talos_agent_api::{AgentEventPayload, AgentMessageBlockContent, AgentUserContent};
    use talos_error::TalosResult;

    fn provider_config(kind: AgentProviderKind) -> AgentProviderConfig {
        match kind {
            AgentProviderKind::Kernel => AgentProviderConfig::Kernel {
                kernel: Default::default(),
            },
            AgentProviderKind::Codex => AgentProviderConfig::Codex {
                launch: Default::default(),
            },
            AgentProviderKind::Antigravity => AgentProviderConfig::Antigravity {
                launch: Default::default(),
            },
            AgentProviderKind::Claude => AgentProviderConfig::Claude {
                launch: Default::default(),
            },
            AgentProviderKind::Pi => AgentProviderConfig::Pi {
                launch: Default::default(),
            },
        }
    }

    struct InvocationFile(&'static str);
    impl AttachmentReader for InvocationFile {
        fn read<'a>(
            &'a self,
            scope: &'a TurnFileScope,
            ids: &'a [String],
        ) -> AgentFuture<'a, TalosResult<Vec<ResolvedAttachment>>> {
            Box::pin(async move {
                assert_eq!(scope.owner_user_id, "owner");
                assert_eq!(scope.project_id, None);
                assert_eq!(ids, ["note"]);
                Ok(vec![ResolvedAttachment {
                    file_id: ids[0].clone(),
                    filename: "note.txt".into(),
                    media_type: "text/plain".into(),
                    size_bytes: self.0.len() as u64,
                    bytes: self.0.into(),
                }])
            })
        }
    }

    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let mut config = execution.config().read().unwrap().clone();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agent/provider-acp/tests/fixtures/agent.py");
    let providers = [
        ("codex", AgentProviderKind::Codex),
        ("antigravity", AgentProviderKind::Antigravity),
        ("pi", AgentProviderKind::Pi),
        ("claude", AgentProviderKind::Claude),
    ];
    for (id, kind) in providers {
        if default_provider_command(kind).is_none() {
            continue;
        }
        let mut definition = AgentDefinitionConfig {
            id: id.into(),
            name: id.into(),
            workspace_scope: AgentWorkspaceScope::Agent,
            conversation_session_id: Some(uuid::Uuid::new_v4().to_string()),
            provider: Some(provider_config(kind)),
            ..Default::default()
        };
        let mut launch = talos_config::ExternalAgentLaunchConfig {
            command: Some("python3".into()),
            args: vec![
                script.to_string_lossy().into_owned(),
                home.path()
                    .join(format!("{}.jsonl", definition.id))
                    .to_string_lossy()
                    .into_owned(),
            ],
            env: Default::default(),
        };
        if kind == AgentProviderKind::Codex {
            launch.args.push("--codex-key".into());
        }
        match definition.provider.as_mut().unwrap() {
            AgentProviderConfig::Codex { launch: current }
            | AgentProviderConfig::Antigravity { launch: current }
            | AgentProviderConfig::Claude { launch: current }
            | AgentProviderConfig::Pi { launch: current } => *current = launch,
            AgentProviderConfig::Kernel { .. } => panic!("expected external Provider"),
        }
        config.agent.agents.push(definition);
    }
    execution.shutdown().await.unwrap();
    config.agent.providers.insert(
        AgentProviderKind::Codex,
        talos_config::AgentProviderDefaults {
            model: Some(talos_config::ModelRef {
                provider: "codex".into(),
                id: "opaque-large".into(),
            }),
            reasoning_effort: Some(talos_config::ReasoningEffort::High),
            permission_mode: Some(talos_config::ToolUserPermissionModeConfig::ApproveForMe),
        },
    );
    crate::tests::persist_fixture_config(&config);
    drop(execution);

    let execution = build_execution_runtime(home.path()).await;
    let host = execution
        .start(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap();
    let harnesses = execution.agent_definitions().target_harnesses().clone();
    let locks = agent_protocol::KeyedLocks::default();
    for (id, kind) in providers {
        if default_provider_command(kind).is_none() {
            continue;
        }
        assert!(
            execution
                .agent_definitions()
                .read_definition(id)
                .unwrap()
                .provider_available
        );
        use talos_types::AgentConfigValue;
        let environment = execution.local_environment(&host).unwrap();
        let harness = harnesses
            .harness(&talos_agent::ProviderInstanceKey::Agent(id.to_owned()))
            .unwrap();
        let catalog = environment
            .list_models(
                context(),
                agent_protocol::ModelListParams {
                    agent_id: Some(id.to_owned()),
                    provider_kind: None,
                    refresh: false,
                },
            )
            .await
            .unwrap();
        assert!(catalog
            .agent_input
            .contains(&talos_types::ModelInputKind::File));
        assert!(catalog
            .agent_input
            .contains(&talos_types::ModelInputKind::Image));
        assert_eq!(catalog.models.len(), 2);
        use talos_types::UserPermissionMode::{self, *};
        let (modes, expected): (&[_], &[_]) = match kind {
            AgentProviderKind::Codex => (&UserPermissionMode::ALL, &["agent-full-access", "agent"]),
            AgentProviderKind::Claude => {
                (&UserPermissionMode::ALL, &["bypassPermissions", "default"])
            }
            AgentProviderKind::Antigravity => {
                (&[AskForApproval, ApproveForMe], &["auto", "default"])
            }
            AgentProviderKind::Pi => (&[FullAccess], &[]),
            AgentProviderKind::Kernel => unreachable!(),
        };
        assert_eq!(catalog.permission_modes, modes);
        // Native permission overrides and additional inputs belong to a registered Work root.
        let mut params = run(&execution, Some(id), "ignored-personal-session");
        let root = format!("{id}-work");
        super::acp_tests::register_agent_roots(
            &config.talos_paths().sqlite_db,
            "owner",
            id,
            &params.context.session.session_id,
            Some(&root),
        )
        .await;
        params.context.session.session_kind = talos_types::SessionKind::Work;
        params.context.session.session_id = root;
        params.context.model = None;
        let mut selection = catalog.default_model_selection.clone();
        if kind == AgentProviderKind::Codex {
            assert_eq!(catalog.default_permission_mode, Some(ApproveForMe));
            assert_eq!(selection.model_ref.id, "opaque-large");
            assert_eq!(
                selection.reasoning_effort,
                Some(talos_config::ReasoningEffort::High)
            );
        } else {
            assert_eq!(catalog.default_permission_mode, modes.first().copied());
            assert_eq!(selection.model_ref.id, "opaque-small");
            selection.model_ref.id = "opaque-large".into();
            selection.reasoning_effort = Some(talos_config::ReasoningEffort::High);
        }
        let options = selection.agent_options.as_mut().unwrap();
        options.insert("native-fast".into(), AgentConfigValue::Boolean(true));
        params.context.model_selection = selection.clone();
        for index in 1..=2 {
            // The same native Session must use each invocation's current file authority.
            assert!(execution
                .resource_bindings
                .file_resources(&params.context.session)
                .is_err_and(|error| error.is_code(ErrorCode::PermissionDenied)));
            let note = if index == 1 { "initial" } else { "additional" };
            execution.use_local_resources(move |_| {
                Box::pin(async move {
                    Ok(SessionResources {
                        attachment_reader: std::sync::Arc::new(InvocationFile(note)),
                        tool_image_store: std::sync::Arc::new(UnusedFiles),
                        session_owner: None,
                    })
                })
            });
            let _resources = execution
                .resource_bindings
                .bind(talos_types::LOCAL_COMPUTER_ID, &params.context.session)
                .await
                .unwrap();
            params.context.turn_id = format!("turn-{index}");
            params.input.turn_id = params.context.turn_id.clone();
            params.input.message_id = format!("message-{index}");
            let _gate = talos_service::test_support::reserve_session_gate(
                &host.session_gate,
                &params.context.identity(),
            )
            .unwrap();
            params.input.blocks[0].block_id = format!("text-{index}");
            params.input.blocks[0].content =
                AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                    text: if index == 1 { "snapshot" } else { "cancel" }.into(),
                });
            let mut file = params.input.blocks[0].clone();
            file.block_id = format!("file-{index}");
            file.content = AgentMessageBlockContent::UserContent(AgentUserContent::File {
                file_id: "note".into(),
            });
            let mut initial = params.clone();
            // Override on the first Turn, then inherit the execution or native default.
            initial.context.permission_mode = if index == 1 {
                modes.last().copied()
            } else {
                None
            };
            if index == 1 {
                initial.input.blocks.push(file.clone());
            }
            let exec = harness.start(initial).await.unwrap();
            exec.admission.permit.consume().await.unwrap();
            let settlement = exec.settlement;
            if index == 2 {
                let identity = params.context.identity();
                // The fixture keeps this prompt running until another input arrives.
                tokio::time::timeout(std::time::Duration::from_secs(20), async {
                    loop {
                        let events = execution
                            .execution_store
                            .turn_events(&identity)
                            .await
                            .unwrap();
                        if events.iter().any(|event| {
                            matches!(event.payload, AgentEventPayload::MessageBlockStarted(_))
                        }) {
                            break;
                        }
                        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                    }
                })
                .await
                .expect("native prompt must start before additional input");
                let activity = |action| {
                    environment.session_activity(
                        context(),
                        talos_types::SessionActivityRequest {
                            session_kind: params.context.session.session_kind,
                            provider_kind: kind,
                            bound_agent_id: Some(id.into()),
                            session_id: params.context.session.session_id.clone(),
                            action,
                        },
                    )
                };
                assert!(activity(talos_types::SessionActivityAction::NativeHistory)
                    .await
                    .unwrap_err()
                    .is_code(ErrorCode::ActiveTurnRunning));
                assert!(matches!(
                    activity(talos_types::SessionActivityAction::BackgroundWork)
                        .await
                        .unwrap(),
                    talos_types::SessionActivityResponse::BackgroundWork { .. }
                ));
                if kind == AgentProviderKind::Codex {
                    let talos_types::SessionActivityResponse::AccountStatus { status } =
                        activity(talos_types::SessionActivityAction::AccountStatus)
                            .await
                            .unwrap()
                    else {
                        panic!("expected Codex account status");
                    };
                    assert_eq!(
                        status.billing_mode,
                        Some(talos_types::AgentBillingMode::ApiKey)
                    );
                }
                let mut input = params.input.clone();
                input.message_id = "additional".into();
                input.blocks = vec![file];
                let admission = harness
                    .submit_input(agent_protocol::AgentInputParams {
                        agent_origin: None,
                        session_input: None,
                        command: None,
                        provider_kind: kind,
                        bound_agent_id: Some(id.into()),
                        identity: params.context.identity(),
                        input,
                    })
                    .await
                    .unwrap();
                admission.permit.consume().await.unwrap();
            }
            let talos_agent::AgentRunSettlement::Finished { result, .. } =
                settlement.recv().await.unwrap()
            else {
                panic!("expected completed Turn");
            };
            result.unwrap();
            drop(_gate);
            drop(_resources);
            if index == 1 {
                let bound_session = execution
                    .execution_store()
                    .session_scope(&params.context.session.session_id)
                    .await
                    .unwrap()
                    .unwrap();
                let title_params = agent_protocol::AgentSessionTitleParams {
                    session: bound_session.clone(),
                    identity: params.context.identity(),
                    mode: agent_protocol::AgentSessionTitleMode::Generate,
                };
                let title = talos_service::test_support::retain_session_title(
                    &execution.execution_store(),
                    &locks,
                    &title_params,
                    || async {
                        if kind == AgentProviderKind::Pi {
                            return talos_service::test_support::session_title_from_user_input(
                                &execution.execution_store(),
                                &title_params,
                            )
                            .await;
                        }
                        Ok(harness
                            .native_session_title(bound_session.clone())
                            .await?
                            .map(|title| agent_protocol::AgentSessionTitleResult {
                                outcome: agent_protocol::AgentSessionTitleOutcome::Generated {
                                    title,
                                },
                                model_usage: None,
                            }))
                    },
                )
                .await
                .unwrap()
                .unwrap();
                let expected = if kind == AgentProviderKind::Pi {
                    "snapshot"
                } else {
                    "Native snapshot"
                };
                assert_eq!(
                    title.outcome,
                    agent_protocol::AgentSessionTitleOutcome::Generated {
                        title: expected.into()
                    }
                );
            }
        }
        // Another process can own an otherwise idle Session during handoff.
        let peer = talos_run_control::SessionOwner::new(
            host.session_owner().root(),
            talos_error::SessionOwnerKind::Tui,
        );
        let source = execution
            .execution_store()
            .session_scope(&params.context.session.session_id)
            .await
            .unwrap()
            .unwrap();
        let lease = peer.pin(&source.session_id).unwrap();
        assert!(environment
            .session_activity(
                context(),
                talos_types::SessionActivityRequest {
                    session_kind: source.session_kind,
                    provider_kind: kind,
                    bound_agent_id: Some(id.into()),
                    session_id: source.session_id.clone(),
                    action: talos_types::SessionActivityAction::NativeHistory,
                }
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::SessionHeld));
        assert!(talos_service::test_support::fork_execution_history(
            &execution.execution_store(),
            Some(harness.as_ref()),
            source.clone(),
            agent_protocol::AgentSessionContext {
                session_id: format!("{id}-fork"),
                ..source
            },
            &params.context.turn_id,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
        drop(lease);
        let current = environment
            .list_models(
                context(),
                agent_protocol::ModelListParams {
                    agent_id: Some(id.to_owned()),
                    provider_kind: None,
                    refresh: false,
                },
            )
            .await
            .unwrap();
        // Work settings persist on its native Session and never change the Primary catalog.
        assert_eq!(
            current.default_model_selection,
            catalog.default_model_selection
        );
        assert_eq!(current.agent_options, catalog.agent_options);
        let native: serde_json::Value = serde_json::from_slice(
            &std::fs::read(home.path().join(format!("{id}.native-1.json"))).unwrap(),
        )
        .unwrap();
        assert_eq!(native["model"], selection.model_ref.id);
        assert_eq!(native["reasoning"], "high");
        assert_eq!(native["fast"], true);
        let calls = std::fs::read_to_string(home.path().join(format!("{id}.jsonl")))
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .collect::<Vec<_>>();
        assert_eq!(
            calls
                .iter()
                .filter(|call| call["method"] == "session/set_config_option"
                    && call["params"]["configId"] == "mode")
                .map(|call| call["params"]["value"].as_str().unwrap())
                .collect::<Vec<_>>(),
            expected
        );
        assert_eq!(
            calls
                .iter()
                .filter(|call| call["method"] == "session/new")
                .count(),
            1
        );
        let prompts = calls
            .iter()
            .filter(|call| call["method"] == "session/prompt")
            .map(|call| &call["params"]["prompt"])
            .collect::<Vec<_>>();
        assert_eq!(prompts.len(), 3);
        assert_eq!(prompts[0][1]["resource"]["text"], "initial");
        assert_eq!(prompts[2][0]["resource"]["text"], "additional");
        let session = execution
            .execution_store()
            .session_scope(&params.context.session.session_id)
            .await
            .unwrap()
            .unwrap();
        assert!(session
            .workspace
            .root
            .ends_with(format!("owner/agents/{id}")));
        let provider_id = talos_agent_provider_acp::provider_id(kind).unwrap();
        assert!(execution
            .execution_store()
            .load_native_binding(talos_store::NativeBindingKey {
                provider_id,
                provider_kind: kind,
                workspace_id: &session.workspace.workspace_id,
                user_id: &session.workspace.user_id,
                bound_agent_id: Some(id),
                session_id: &session.session_id,
            })
            .await
            .unwrap()
            .is_some());
    }
    assert!(!home.path().join("data/acp").exists());
    let mut candidate = execution.config().read().unwrap().clone();
    match candidate.agent.agents[0].provider.as_mut().unwrap() {
        AgentProviderConfig::Codex { launch }
        | AgentProviderConfig::Antigravity { launch }
        | AgentProviderConfig::Claude { launch }
        | AgentProviderConfig::Pi { launch } => launch.args.push("changed".into()),
        AgentProviderConfig::Kernel { .. } => panic!("expected external Provider"),
    }
    assert!(execution
        .agent_definitions()
        .prepare_config(candidate)
        .err()
        .unwrap()
        .is_code(ErrorCode::Conflict));
    execution.shutdown().await.unwrap();
}

#[cfg(feature = "acp-antigravity")]
#[tokio::test]
async fn agy_discovers_models_and_closes_the_probe_without_a_prompt() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let mut config = execution.config().read().unwrap().clone();
    let script = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agent/provider-acp/tests/fixtures/agy.py");
    let log = home.path().join("agy.jsonl");
    config.agent.agents.push(AgentDefinitionConfig {
        id: "agy".into(),
        name: "Agy".into(),
        provider: Some(AgentProviderConfig::Antigravity {
            launch: talos_config::ExternalAgentLaunchConfig {
                command: Some("python3".into()),
                args: vec![
                    script.display().to_string(),
                    log.display().to_string(),
                    "--close".into(),
                ],
                env: Default::default(),
            },
        }),
        ..Default::default()
    });
    execution
        .agent_definitions()
        .prepare_config(config)
        .unwrap()
        .publish();
    let discover = async || {
        execution
            .environment()
            .list_models(
                context(),
                ModelListParams {
                    agent_id: Some("agy".into()),
                    provider_kind: None,
                    refresh: false,
                },
            )
            .await
            .unwrap()
    };
    let (catalog, concurrent) = tokio::join!(discover(), discover());
    assert_eq!(catalog.models, concurrent.models);
    assert_eq!(catalog.models, discover().await.models);
    assert_eq!(catalog.default_model_selection.model_ref.id, "default");
    assert!(catalog.models.iter().any(|m| m.model.id == "opaque-small"));
    // Both callers may inspect auth while sharing a single options probe.
    for result in [&catalog, &concurrent] {
        let account = &result.accounts[0].status;
        assert_eq!(
            account.authentication,
            Some(talos_types::AgentAuthenticationState::Authenticated)
        );
        assert_eq!(account.billing_mode, None);
    }
    let methods: Vec<_> = std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap()["method"].clone())
        .filter(|method| method != "initialize" && method != "auth/status")
        .collect();
    assert_eq!(methods, ["session/new", "session/close"]);
    execution.shutdown().await.unwrap();
}

#[cfg(feature = "acp-codex")]
#[test]
fn ordinary_session_provider_route_does_not_create_a_personal_conversation() {
    let definitions =
        talos_agent::AgentDefinitionLoader::load(&talos_config::Config::default().agent).unwrap();
    assert!(definitions.is_empty());
}

#[cfg(all(unix, feature = "acp"))]
#[tokio::test]
async fn tool_path_drives_provider_listing_creation_and_launch() {
    use std::os::unix::fs::PermissionsExt;

    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    for name in [
        "codex",
        "codex-acp",
        "claude",
        "claude-agent-acp",
        "pi",
        "pi-acp",
        "agy",
    ] {
        let file = bin.path().join(name);
        std::fs::write(
            &file,
            "#!/bin/sh\nprintf '%s' \"$PATH\" > \"$0.path\"\nexit 1\n",
        )
        .unwrap();
        std::fs::set_permissions(file, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let execution =
        build_execution_runtime_with_path(home.path(), vec![bin.path().to_owned()]).await;
    let environment = execution.environment();
    let providers = environment.list_agent_providers(context()).await.unwrap();
    assert_eq!(providers.data.len(), 5);
    for provider in providers.data {
        assert!(provider.available, "{provider:?}");
    }
    let mut params = create();
    params.provider_kind = AgentProviderKind::Codex;
    assert!(
        environment
            .create_agent_definition(context(), params)
            .await
            .unwrap()
            .provider_available
    );
    // The fake adapter records its child PATH and exits before the ACP handshake.
    assert!(execution
        .environment()
        .list_models(
            context(),
            ModelListParams {
                agent_id: None,
                provider_kind: Some(AgentProviderKind::Codex),
                refresh: false,
            },
        )
        .await
        .is_err());
    let path = std::fs::read_to_string(bin.path().join("codex-acp.path")).unwrap();
    assert_eq!(
        std::env::split_paths(&path).next().as_deref(),
        Some(bin.path())
    );
    execution.shutdown().await.unwrap();
}

#[cfg(feature = "acp-codex")]
#[tokio::test]
async fn explicit_launch_path_overrides_tool_discovery() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let key = if cfg!(windows) { "Path" } else { "PATH" };
    let launch = talos_config::ExternalAgentLaunchConfig {
        env: std::collections::BTreeMap::from([(key.into(), home.path().display().to_string())]),
        ..Default::default()
    };
    let env = execution.definition_factory.launch_environment(&launch);
    assert_eq!(env.len(), 1);
    assert_eq!(env["PATH"], home.path().display().to_string());
    assert_eq!(
        execution
            .definition_factory
            .check_provider(AgentProviderKind::Codex, Some(&launch)),
        Some(Reason::MissingCli)
    );
    execution.shutdown().await.unwrap();
}

#[cfg(all(unix, feature = "acp-claude", feature = "acp-codex"))]
#[tokio::test]
async fn native_billing_follows_claude_cli_and_codex_v2_independently_of_quota() {
    use std::os::unix::fs::PermissionsExt;
    use talos_types::AgentBillingMode;

    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let script = r#"#!/usr/bin/env python3
import json, sys
from pathlib import Path
if Path(sys.argv[0]).name == 'claude':
    assert sys.argv[1:] == ['auth', 'status', '--text']
    if Path(sys.argv[0]).with_suffix('.fail').exists():
        sys.exit(1)
    print('Auth token: ANTHROPIC_AUTH_TOKEN')
    print('Anthropic base URL: https://api.deepseek.com/anthropic')
    sys.exit(0)
gateway = Path(sys.argv[0]).with_suffix(".selected").exists()
ready = False
def send(**msg):
    print(json.dumps({'jsonrpc':'2.0', **msg}), flush=True)
for line in sys.stdin:
    req = json.loads(line)
    method, rid = req.get('method'), req.get('id')
    if method == 'initialize':
        send(id=rid, result={'protocolVersion':2,'info':{'name':'fixture','version':'1'},
                             'capabilities':{'auth':{'status':{}},'session':{},'quota':{}}})
    elif method == 'auth/status':
        if 'codex' in sys.argv[0] and not ready:
            send(id=rid, result={'state':'unknown','accounts':[]})
            continue
        account = {'label':'Fixture','active':True,'email':'private@example.com'}
        if 'claude' in sys.argv[0]:
            account['_meta'] = {'claudeCode':{'kind':'account','plan':'max'}}
        else:
            account['label'] = 'ChatGPT Plus'
        accounts = [account]
        if not gateway and 'codex' in sys.argv[0]:
            accounts.append({'active':False, 'label':'Custom model gateway'})
        send(id=rid, result={'state':'authenticated','accounts':accounts})
    elif method == 'quota/status':
        ready = True
        if gateway:
            send(method='_auth/status_update', params={'authStatus':{'kind':'gateway','label':'Custom model gateway'}})
        pools = [] if not gateway else [{'poolId':'limit','meters':[]}]
        send(id=rid, result={'pools':pools})
"#;
    for name in ["codex", "codex-acp", "claude", "claude-agent-acp"] {
        let path = bin.path().join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let selected = bin.path().join("codex-acp.selected");
    for (provider, gateway, expected) in [
        (AgentProviderKind::Claude, false, AgentBillingMode::ApiKey),
        (
            AgentProviderKind::Codex,
            false,
            AgentBillingMode::Subscription,
        ),
        (AgentProviderKind::Codex, true, AgentBillingMode::ApiKey),
        (
            AgentProviderKind::Codex,
            false,
            AgentBillingMode::Subscription,
        ),
    ] {
        if gateway {
            std::fs::write(&selected, "").unwrap();
        } else if selected.exists() {
            std::fs::remove_file(&selected).unwrap();
        }
        let execution =
            build_execution_runtime_with_path(home.path(), vec![bin.path().to_owned()]).await;
        let catalog = execution
            .environment()
            .list_models(
                context(),
                ModelListParams {
                    agent_id: None,
                    provider_kind: Some(provider),
                    refresh: true,
                },
            )
            .await
            .unwrap();
        let status = &catalog.accounts[0].status;
        assert_eq!(status.billing_mode, Some(expected));
        if gateway {
            assert_eq!(status.quota, None);
        }
        assert!(!serde_json::to_string(&status).unwrap().contains("private"));
        if provider == AgentProviderKind::Claude {
            // A failed CLI must not fall back to the adapter's stale Max login.
            std::fs::write(bin.path().join("claude.fail"), "").unwrap();
            let error = execution
                .environment()
                .list_models(
                    context(),
                    ModelListParams {
                        agent_id: None,
                        provider_kind: Some(AgentProviderKind::Claude),
                        refresh: true,
                    },
                )
                .await
                .unwrap_err();
            assert_eq!(error.error_code(), ErrorCode::ProviderUnavailable);
        }
        execution.shutdown().await.unwrap();
    }
}

#[cfg(all(unix, feature = "acp-pi"))]
#[tokio::test]
async fn pi_catalog_checks_each_service_once_and_reuses_the_snapshot() {
    use std::os::unix::fs::PermissionsExt;
    use talos_types::AgentBillingMode;

    let home = tempfile::tempdir().unwrap();
    let bin = tempfile::tempdir().unwrap();
    let script = r#"#!/usr/bin/env python3
import json, os, sys
from pathlib import Path
exe = Path(sys.argv[0])
barrier = exe.parent / "checks.fifo"
if exe.name in ("pi", "configured pi"):
    provider = sys.argv[4]
    assert sys.argv[1:] == ["auth", "check", "--provider", provider, "--json", "--no-refresh"]
    with exe.with_suffix(".calls").open("a") as log:
        print(provider, file=log)
    if provider == "radius":
        print(json.dumps(dict(provider=provider, status="not_ready", reason="credentials_not_configured")))
        sys.exit(1)
    # Both processes must be running before either can finish.
    if provider == "deepseek":
        assert barrier.read_text() == "ready"
    else:
        barrier.write_text("ready")
    kind = {"deepseek": "api_key", "google-ai-ultra": "oauth"}[provider]
    print(json.dumps(dict(provider=provider, status="ready", authType=kind, email="private@example.com")))
    sys.exit(0)
if not barrier.exists():
    os.mkfifo(barrier)
models = ["google-ai-ultra/three", "deepseek/one", "deepseek/two", "radius/four"]
for line in sys.stdin:
    req = json.loads(line)
    method = req.get("method")
    if method == "initialize":
        result = dict(protocolVersion=1, agentCapabilities=dict(sessionCapabilities=dict(close={})))
    elif method in ("session/new", "session/set_config_option"):
        current = req["params"].get("value", models[0])
        result = dict(configOptions=[dict(id="model", name="Model", category="model", type="select",
            currentValue=current, options=[dict(value=m, name=m) for m in models])])
        if method == "session/new":
            result["sessionId"] = str(req["id"])
    elif method == "session/close":
        result = {}
    else:
        continue
    print(json.dumps(dict(jsonrpc="2.0", id=req["id"], result=result)), flush=True)
"#;
    for name in ["pi", "configured pi", "pi-acp"] {
        let path = bin.path().join(name);
        std::fs::write(&path, script).unwrap();
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let execution =
        build_execution_runtime_with_path(home.path(), vec![bin.path().to_owned()]).await;
    let mut config = execution.config().read().unwrap().clone();
    config.agent.agents.push(AgentDefinitionConfig {
        id: "pi-test".into(),
        name: "Pi Test".into(),
        provider: Some(AgentProviderConfig::Pi {
            launch: talos_config::ExternalAgentLaunchConfig {
                command: Some(bin.path().join("pi-acp")),
                env: [(
                    "PI_ACP_PI_COMMAND".into(),
                    bin.path().join("configured pi").display().to_string(),
                )]
                .into(),
                ..Default::default()
            },
        }),
        ..Default::default()
    });
    execution
        .agent_definitions()
        .prepare_config(config)
        .unwrap()
        .publish();
    for refresh in [true, false] {
        let catalog = execution
            .environment()
            .list_models(
                context(),
                ModelListParams {
                    agent_id: Some("pi-test".into()),
                    provider_kind: None,
                    refresh,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            catalog
                .accounts
                .iter()
                .map(|account| (account.label.as_deref(), account.status.billing_mode))
                .collect::<Vec<_>>(),
            [
                (Some("DeepSeek"), Some(AgentBillingMode::ApiKey)),
                (
                    Some("Google AI Ultra"),
                    Some(AgentBillingMode::Subscription)
                ),
            ]
        );
        assert!(!serde_json::to_string(&catalog)
            .unwrap()
            .contains("private@example.com"));
    }
    assert!(!bin.path().join("pi.calls").exists());
    let log = std::fs::read_to_string(bin.path().join("configured pi.calls")).unwrap();
    let mut calls = log.lines().collect::<Vec<_>>();
    calls.sort_unstable();
    assert_eq!(calls, ["deepseek", "google-ai-ultra", "radius"]);
    execution.shutdown().await.unwrap();
}
