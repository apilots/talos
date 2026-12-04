use super::*;
use crate::rpc_host::tests::UnusedFiles;
use talos_config::{Config, TalosPaths};

fn context() -> WorkerEnvironmentContext {
    WorkerEnvironmentContext {
        user_id: "owner".into(),
        username: None,
        workspace_id: None,
    }
}
async fn build_worker(home: &std::path::Path) -> crate::TalosWorker {
    let mut config = Config::default().with_runtime_paths(TalosPaths::from_home(home.to_owned()));
    // An unconfigured model produces a local setup error, never a supplier request.
    config.llm.anthropic.api_key = None;
    config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        id: config.llm.model.clone(),
        name: config.llm.model.clone(),
        context_window: 32768,
        reasoning: false,
        reasoning_effort: Default::default(),
        reasoning_efforts: None,
        reasoning_replay: Default::default(),
        request_parameters: Default::default(),
        speed: Default::default(),
        input: vec![],
        cost: Default::default(),
    }];
    let config = if config.source_path().exists() {
        config.reload().unwrap()
    } else {
        std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
        let mut value = serde_json::to_value(&config).unwrap();
        value["logging"].as_object_mut().unwrap().remove("file");
        value["storage"]
            .as_object_mut()
            .unwrap()
            .remove("connection_string");
        std::fs::write(config.source_path(), serde_json::to_string(&value).unwrap()).unwrap();
        config
    };
    crate::TalosWorker::build(
        config,
        crate::TalosWorkerResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            agent_control: None,
            automation_control: None,
        },
    )
    .await
    .unwrap()
}
fn create() -> AgentDefinitionCreateParams {
    AgentDefinitionCreateParams {
        agent_id: "agent-id".into(),
        name: "Reviewer".into(),
        enabled: true,
        description: "Review code".into(),
        instructions: "Use evidence".into(),
        provider_kind: AgentProviderKind::Kernel,
    }
}

#[tokio::test]
async fn definitions_persist_empty_instructions_and_reject_stale_updates() {
    let home = tempfile::tempdir().unwrap();
    let worker = build_worker(home.path()).await;
    let definitions = worker.agent_definitions();
    let mut params = create();
    params.instructions.clear();
    let first = definitions.create(context(), params.clone()).await.unwrap();
    let listed = definitions
        .list(context(), AgentDefinitionListParams {})
        .await
        .unwrap();
    let listed_agent = listed
        .data
        .iter()
        .find(|definition| definition.agent_id == first.agent_id)
        .expect("created Agent should be listed");
    assert_eq!(listed_agent.definition_revision, first.definition_revision);
    let read = definitions
        .read(
            context(),
            AgentDefinitionReadParams {
                agent_id: first.agent_id.clone(),
            },
        )
        .await
        .unwrap();
    assert!(read.instructions.is_empty());
    let stored = definitions
        .definition_store()
        .load_agent_definitions_raw()
        .unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, first.agent_id);
    assert!(stored[0].provider.is_none());
    assert_eq!(definitions.create(context(), params).await.unwrap(), first);
    let changed = definitions
        .update(
            context(),
            AgentDefinitionUpdateParams {
                agent_id: first.agent_id.clone(),
                expected_definition_revision: 1,
                name: "Updated".into(),
                enabled: true,
                description: "Changed".into(),
                instructions: "New instructions".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(changed.definition_revision, 2);
    let updated_read = definitions
        .read(
            context(),
            AgentDefinitionReadParams {
                agent_id: changed.agent_id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(updated_read.instructions, "New instructions");
    assert!(definitions
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: first.agent_id.clone(),
                expected_definition_revision: 1
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(worker
        .harnesses()
        .iter()
        .any(|(id, _)| id == &first.agent_id));
    worker.shutdown().await.unwrap();
    drop(definitions);
    drop(worker);
    let restarted = build_worker(home.path()).await;
    let loaded = restarted
        .agent_definitions()
        .read(
            context(),
            AgentDefinitionReadParams {
                agent_id: first.agent_id.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(loaded, changed);
    restarted
        .agent_definitions()
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: first.agent_id,
                expected_definition_revision: 2,
            },
        )
        .await
        .unwrap();
    assert_eq!(
        restarted
            .agent_definitions()
            .definition_snapshot()
            .unwrap()
            .len(),
        1
    );
    let store = YamlConfigStore::with_env_path(
        restarted.config().read().unwrap().source_path(),
        restarted.config().read().unwrap().talos_paths().env_file,
    );
    let previous = store.load_agent_definitions_raw().unwrap();
    let mut next = previous.clone();
    next.push(AgentDefinitionConfig {
        id: "yaml-agent".into(),
        name: "From YAML".into(),
        workspace_scope: AgentWorkspaceScope::Agent,
        ..Default::default()
    });
    store.save_agent_definitions(&previous, &next).unwrap();
    let changes = restarted.deployment_updates();
    restarted
        .config_service()
        .reload_config(Default::default())
        .await
        .unwrap();
    assert!(changes.has_changed().unwrap());
    assert!(restarted
        .harnesses()
        .iter()
        .any(|(id, _)| id == "yaml-agent"));
    restarted.shutdown().await.unwrap();
}

fn run(worker: &crate::TalosWorker, agent_id: &str, session_id: &str) -> AgentRunParams {
    use talos_agent_api::*;
    let config = worker.config();
    let config = config.read().unwrap();
    let definition = worker
        .agent_definitions()
        .definition_snapshot()
        .unwrap()
        .into_iter()
        .find(|definition| definition.agent_id == agent_id)
        .unwrap();
    let session_id = definition
        .conversation_session_id
        .as_deref()
        .unwrap_or(session_id);
    let personal = definition.conversation_session_id.is_some();
    let model_selection = talos_types::resolve_default_model_selection(&config.llm).unwrap();
    let model = talos_types::resolve_model_catalog(&config.llm)
        .into_iter()
        .find(|model| {
            model.provider == model_selection.model_ref.provider
                && model.model.id == model_selection.model_ref.id
        })
        .unwrap();
    AgentRunParams {
        subagent_limit: None,
        command: None,
        automation_origin: None,
        context: AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: AgentSessionContext {
                agent_id: agent_id.into(),
                session_id: session_id.into(),
                definition: None,
                workspace: config.resolve_workspace("default", "owner").unwrap(),
            },
            turn_id: "turn-1".into(),
            project_id: None,
            working_directory: if personal {
                None
            } else {
                Some(config.talos_paths().talos_home.join("project"))
            },
            environment: None,
            model,
            model_selection,
            permission_mode: Default::default(),
        },
        input: AgentMessage {
            message_id: "message-1".into(),
            turn_id: "turn-1".into(),
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![AgentMessageBlock {
                block_id: "text-1".into(),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::UserContent(
                    talos_types::AgentUserContent::Text {
                        text: "Check the workspace".into(),
                    },
                ),
                started_at: 1,
                completed_at: Some(1),
            }],
            created_at: 1,
            completed_at: Some(1),
        },
        intent: AgentRunIntent::Start,
    }
}

#[tokio::test]
async fn bound_definition_and_canonical_history_survive_edit_restart_and_removal() {
    let home = tempfile::tempdir().unwrap();
    let worker = build_worker(home.path()).await;
    let first = worker
        .agent_definitions()
        .create(context(), create())
        .await
        .unwrap();
    let (_, harness) = worker
        .harnesses()
        .into_iter()
        .find(|(id, _)| id == &first.agent_id)
        .unwrap();
    let session_id = first.conversation_session_id.clone().unwrap();
    let params = run(&worker, &first.agent_id, &session_id);
    let execution = harness.start(params.clone()).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    // This verifies durable admission even when the user's model is not configured.
    let _outcome = execution.settlement.recv().await.unwrap();
    let saved = worker
        .execution_store()
        .session_scope(&session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        saved.definition.as_ref().unwrap().instructions,
        "Use evidence"
    );
    assert!(saved
        .workspace
        .root
        .ends_with("workspace-talos/owner/agents/agent-id"));
    worker
        .agent_definitions()
        .update(
            context(),
            AgentDefinitionUpdateParams {
                agent_id: first.agent_id.clone(),
                expected_definition_revision: 1,
                name: "Changed".into(),
                enabled: true,
                description: "Changed".into(),
                instructions: "New instructions".into(),
            },
        )
        .await
        .unwrap();
    assert!(harness
        .read_session_execution_state(params.context.session.clone())
        .await
        .unwrap()
        .is_some());
    drop(harness);
    worker.shutdown().await.unwrap();
    drop(worker);
    let worker = build_worker(home.path()).await;
    let (_, harness) = worker
        .harnesses()
        .into_iter()
        .find(|(id, _)| id == &first.agent_id)
        .unwrap();
    assert!(harness
        .replay_admitted_run(params.clone())
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        worker
            .execution_store()
            .session_scope(&session_id)
            .await
            .unwrap(),
        Some(saved)
    );
    drop(harness);
    worker
        .agent_definitions()
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: first.agent_id.clone(),
                expected_definition_revision: 2,
            },
        )
        .await
        .unwrap();
    worker.shutdown().await.unwrap();
    drop(worker);
    let worker = build_worker(home.path()).await;
    let environment = worker.environment();
    let page = environment
        .read_session_events(AgentSessionEventsParams {
            session: params.context.session.clone(),
            after_cursor: None,
            limit: 20,
        })
        .await
        .unwrap();
    assert!(!page.events.is_empty());
    assert!(!worker
        .harnesses()
        .iter()
        .any(|(id, _)| id == &first.agent_id));
    let mut other = params.context.session;
    other.workspace.user_id = "other-user".into();
    assert!(environment
        .read_session_events(AgentSessionEventsParams {
            session: other,
            after_cursor: None,
            limit: 20
        })
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    worker.shutdown().await.unwrap();
}

#[tokio::test]
async fn disabled_definition_cannot_admit_a_new_session() {
    let home = tempfile::tempdir().unwrap();
    let worker = build_worker(home.path()).await;
    let mut definition = create();
    definition.enabled = false;
    worker
        .agent_definitions()
        .create(context(), definition)
        .await
        .unwrap();
    let (_, harness) = worker
        .harnesses()
        .into_iter()
        .find(|(id, _)| id == "agent-id")
        .unwrap();
    let result = harness
        .start(run(&worker, "agent-id", "new-disabled-session"))
        .await;
    assert!(matches!(result,Err(error) if error.is_code(ErrorCode::Conflict)));
    worker.shutdown().await.unwrap();
}
