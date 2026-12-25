use super::*;
use crate::computer::host::tests::UnusedFiles;
use talos_config::{Config, TalosPaths};

#[path = "harness_agent_session_tests.rs"]
mod agent_sessions;

#[path = "definitions_acp_tests.rs"]
mod acp;

#[path = "definitions_reload_tests.rs"]
mod reload_tests;

fn context() -> EnvironmentContext {
    EnvironmentContext {
        user_id: "owner".into(),
        username: None,
        workspace_id: None,
    }
}
async fn build_execution_runtime(home: &std::path::Path) -> crate::computer::ExecutionRuntime {
    build_execution_runtime_with_path(home, Vec::new()).await
}

async fn build_execution_runtime_with_path(
    home: &std::path::Path,
    path: Vec<std::path::PathBuf>,
) -> crate::computer::ExecutionRuntime {
    let mut config = Config::default().with_runtime_paths(TalosPaths::from_home(home.to_owned()));
    config.agent.kernel.tools.environment.path_prepend = path;
    config.apply_derived_paths();
    // An unconfigured model produces a local setup error, never a supplier request.
    config.llm.anthropic.api_key = None;
    crate::test_support::config::configure_model(&mut config);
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
    crate::computer::ExecutionRuntime::build(
        config,
        crate::computer::SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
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
        provider_kind: AgentProviderKind::Kernel,
    }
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
async fn definition_reads_wait_for_an_admitted_publication() {
    use std::future::poll_fn;
    use std::task::Poll;

    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let definitions = execution.agent_definitions();
    let params = create();
    let publication = definitions
        .factory
        .plugin_manager()
        .begin_publication()
        .await;
    let mut create = definitions.create(context(), params.clone());
    let mut list = definitions.list(context());
    let mut read = definitions.read(
        context(),
        AgentDefinitionReadParams {
            agent_id: params.agent_id,
        },
    );
    poll_fn(|cx| {
        assert!(create.as_mut().poll(cx).is_pending());
        assert!(list.as_mut().poll(cx).is_pending());
        assert!(read.as_mut().poll(cx).is_pending());
        Poll::Ready(())
    })
    .await;
    drop(publication);

    let created = create.await.unwrap();
    let snapshot = list.await.unwrap();
    let observed = snapshot
        .data
        .iter()
        .find(|definition| definition.agent_id == created.agent_id)
        .unwrap();
    assert_eq!(observed.definition_revision, created.definition_revision);
    assert_eq!(read.await.unwrap(), created);
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn definition_edits_are_retryable_and_reject_external_revision_changes() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let definitions = execution.agent_definitions();
    let mut params = create();
    params.description.clear();
    let first = definitions.create(context(), params.clone()).await.unwrap();
    let store = definitions.definition_store();
    let stored = store.load_agent_definitions_raw().unwrap();
    assert_eq!(stored.len(), 1);
    assert_eq!(stored[0].id, first.agent_id);
    assert!(stored[0].provider.is_none());
    assert!(stored[0].description.is_none());
    assert!(first.description.is_empty());
    assert_eq!(definitions.create(context(), params).await.unwrap(), first);

    let mut edit = AgentDefinitionUpdateParams {
        agent_id: first.agent_id.clone(),
        expected_definition_revision: first.definition_revision,
        name: "Updated".into(),
        enabled: true,
        description: "Changed".into(),
    };
    let changed = definitions.update(context(), edit.clone()).await.unwrap();
    assert_ne!(changed.definition_revision, first.definition_revision);
    assert_eq!(
        definitions.update(context(), edit.clone()).await.unwrap(),
        changed
    );

    let previous = store.load_agent_definitions_raw().unwrap();
    let mut next = previous.clone();
    next[0].name = "Edited on disk".into();
    store
        .save_agent_definition(&previous, 0, next.first())
        .unwrap();
    let updated_revision = next[0].content_revision().unwrap();
    let additional = AgentDefinitionConfig {
        id: "yaml-agent".into(),
        name: "From YAML".into(),
        ..Default::default()
    };
    store
        .save_agent_definition(&next, 1, Some(&additional))
        .unwrap();
    edit.expected_definition_revision = changed.definition_revision;
    edit.name = "Must not overwrite disk edit".into();
    assert!(definitions
        .update(context(), edit)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(definitions
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: first.agent_id.clone(),
                expected_definition_revision: changed.definition_revision,
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));

    let updates = execution.agent_inventory_updates();
    execution
        .manager()
        .config()
        .unwrap()
        .reload_config(Default::default())
        .await
        .unwrap();
    assert!(updates.has_changed().unwrap());
    let reloaded = definitions.read_definition(&first.agent_id).unwrap();
    assert_eq!(reloaded.name, "Edited on disk");
    assert_eq!(reloaded.definition_revision, updated_revision);
    assert!(execution
        .harnesses()
        .iter()
        .any(|(key, _)| key == &talos_agent::ProviderInstanceKey::Agent("yaml-agent".into())));
    let manual = definitions.read_definition("yaml-agent").unwrap();
    assert!(manual.description.is_empty());
    let renamed = definitions
        .update(
            context(),
            AgentDefinitionUpdateParams {
                agent_id: manual.agent_id,
                expected_definition_revision: manual.definition_revision,
                name: "Renamed in UI".into(),
                enabled: manual.enabled,
                description: manual.description,
            },
        )
        .await
        .unwrap();
    assert!(renamed.description.is_empty());
    assert!(store.load_agent_definitions_raw().unwrap()[1]
        .description
        .is_none());
    execution.shutdown().await.unwrap();
}

fn run(
    execution: &crate::computer::ExecutionRuntime,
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
        provider_kind,
        bound_agent_id: bound_agent_id.map(str::to_owned),
        session_id,
        definition: None,
        workspace: config.resolve_workspace("default", "owner").unwrap(),
    };
    let mut params = crate::test_support::config::run_params(&config, scope, "message-1");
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

// Admission is durable even when the local model is unconfigured.
async fn admit(harness: &dyn AgentHarness, params: AgentRunParams) {
    let execution = harness.start(params).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    let _outcome = execution.settlement.recv().await.unwrap();
}

#[tokio::test]
async fn bound_definition_and_canonical_history_survive_edit_restart_and_removal() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    std::fs::write(home.path().join(".env"), "AGENT_TEST_VALUE=expanded\n").unwrap();
    let first = execution
        .agent_definitions()
        .create(context(), create())
        .await
        .unwrap();
    let (_, harness) = execution
        .harnesses()
        .into_iter()
        .find(|(key, _)| key == &talos_agent::ProviderInstanceKey::Agent(first.agent_id.clone()))
        .unwrap();
    let session_id = first.conversation_session_id.clone().unwrap();
    let params = run(&execution, Some(&first.agent_id), &session_id);
    admit(harness.as_ref(), params.clone()).await;
    let saved = execution
        .execution_store()
        .session_scope(&session_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved.definition.as_ref().unwrap().name, first.name);
    assert!(saved
        .workspace
        .root
        .ends_with("workspace-talos/owner/agents/agent-id"));
    let changed = execution
        .agent_definitions()
        .update(
            context(),
            AgentDefinitionUpdateParams {
                agent_id: first.agent_id.clone(),
                expected_definition_revision: first.definition_revision,
                name: "${AGENT_TEST_VALUE}".into(),
                enabled: true,
                description: "Changed".into(),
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
    execution.shutdown().await.unwrap();
    drop(execution);
    let execution = build_execution_runtime(home.path()).await;
    assert_eq!(
        execution
            .agent_definitions()
            .read_definition(&first.agent_id)
            .unwrap(),
        changed
    );
    let (_, harness) = execution
        .harnesses()
        .into_iter()
        .find(|(key, _)| key == &talos_agent::ProviderInstanceKey::Agent(first.agent_id.clone()))
        .unwrap();
    assert!(harness
        .replay_admitted_run(params.clone())
        .await
        .unwrap()
        .is_some());
    assert_eq!(
        execution
            .execution_store()
            .session_scope(&session_id)
            .await
            .unwrap(),
        Some(saved)
    );
    drop(harness);
    execution
        .agent_definitions()
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: first.agent_id.clone(),
                expected_definition_revision: changed.definition_revision,
            },
        )
        .await
        .unwrap();
    execution.shutdown().await.unwrap();
    drop(execution);
    let execution = build_execution_runtime(home.path()).await;
    let environment = execution.environment();
    let page = environment
        .read_session_events(AgentSessionEventsParams {
            session: params.context.session.clone(),
            after_cursor: None,
            limit: 20,
        })
        .await
        .unwrap();
    assert!(!page.events.is_empty());
    assert!(!execution
        .harnesses()
        .iter()
        .any(|(key, _)| key == &talos_agent::ProviderInstanceKey::Agent(first.agent_id.clone())));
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
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn session_maintenance_uses_the_execution_binding_and_preserves_identity_checks() {
    let home = tempfile::tempdir().unwrap();
    std::fs::create_dir(home.path().join("project")).unwrap();
    let execution = build_execution_runtime(home.path()).await;
    // A managed Agent is present while an ordinary TUI Session uses the default route.
    execution
        .agent_definitions()
        .create(context(), create())
        .await
        .unwrap();
    let harness = execution
        .harnesses
        .harness(&talos_agent::ProviderInstanceKey::Shared(
            AgentProviderKind::Kernel,
        ))
        .unwrap();
    let params = run(&execution, None, "maintenance");
    let session = params.context.session.clone();
    let mut unstarted = session.clone();
    unstarted.session_id = "unstarted".into();
    harness
        .close_session(unstarted.clone(), Default::default())
        .await
        .unwrap();
    assert!(execution
        .execution_store()
        .session_scope(&unstarted.session_id)
        .await
        .unwrap()
        .is_none());

    admit(harness.as_ref(), params).await;
    let state = harness
        .read_session_execution_state(session.clone())
        .await
        .unwrap()
        .unwrap();
    let mut other_user = session.clone();
    other_user.workspace.user_id = "other-user".into();
    assert!(harness
        .close_session(other_user.clone(), state.history_cursor.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(harness
        .clear_session(other_user.clone(), state.history_cursor.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(harness
        .retire_session(other_user, state.history_cursor.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));

    harness
        .close_session(session.clone(), state.history_cursor.clone())
        .await
        .unwrap();
    harness
        .clear_session(session.clone(), state.history_cursor.clone())
        .await
        .unwrap();
    harness
        .clear_session(session.clone(), state.history_cursor)
        .await
        .unwrap();
    let cleared = harness
        .read_session_execution_state(session.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cleared.history_cursor.history_generation, 1);
    harness
        .retire_session(session.clone(), cleared.history_cursor.clone())
        .await
        .unwrap();
    harness
        .retire_session(session.clone(), cleared.history_cursor)
        .await
        .unwrap();
    assert!(execution
        .execution_store()
        .is_retired(&session.session_id)
        .await
        .unwrap());
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn disabled_definition_cannot_admit_a_new_session() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let mut definition = create();
    definition.enabled = false;
    execution
        .agent_definitions()
        .create(context(), definition)
        .await
        .unwrap();
    let inventory = execution.agent_definitions().list(context()).await.unwrap();
    let observed = inventory
        .data
        .iter()
        .find(|observed| observed.agent_id == "agent-id")
        .unwrap();
    assert!(!observed.enabled);
    assert!(observed.provider_available);
    let (_, harness) = execution
        .harnesses()
        .into_iter()
        .find(|(key, _)| key == &talos_agent::ProviderInstanceKey::Agent("agent-id".into()))
        .unwrap();
    let result = harness
        .start(run(&execution, Some("agent-id"), "new-disabled-session"))
        .await;
    assert!(matches!(result,Err(error) if error.is_code(ErrorCode::Conflict)));
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn definition_publication_updates_an_existing_execution_entry() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let host = execution
        .start(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap();
    let capabilities = execution
        .execution_capabilities(&host, &uuid::Uuid::new_v4().to_string())
        .unwrap();
    let storage = talos_store::in_memory_storage().await.unwrap();
    let session_store = Arc::new(
        talos_store::session::SqliteSessionStore::new(storage.clone())
            .await
            .unwrap(),
    );
    let project_store = Arc::new(
        talos_store::project::SqliteProjectStore::new(storage)
            .await
            .unwrap(),
    );
    let sessions = Arc::new(crate::sessions::SessionService::new(
        session_store.clone(),
        project_store,
        None,
        &capabilities,
    ));
    let events = Arc::new(crate::TimelineEventService::new(session_store));
    host.install_driver(crate::turns::AgentExecutionDriver::new(
        capabilities,
        events,
        sessions,
    ));
    let mut session = run(&execution, None, "publication-check").context.session;
    session.bound_agent_id = Some("agent-id".into());
    assert!(execution
        .start(talos_error::SessionOwnerKind::Server)
        .await
        .unwrap()
        .execution()
        .unwrap()
        .maintain_session(
            session.clone(),
            Default::default(),
            crate::turns::SessionMaintenance::Close,
            None,
        )
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::ResourceNotFound));
    let definitions = execution.agent_definitions();
    let created = definitions.create(context(), create()).await.unwrap();
    host.execution()
        .unwrap()
        .maintain_session(
            session.clone(),
            Default::default(),
            crate::turns::SessionMaintenance::Close,
            None,
        )
        .await
        .unwrap();
    definitions
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: created.agent_id.clone(),
                expected_definition_revision: created.definition_revision,
            },
        )
        .await
        .unwrap();
    assert!(host
        .execution()
        .unwrap()
        .maintain_session(
            session,
            Default::default(),
            crate::turns::SessionMaintenance::Close,
            None,
        )
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::ResourceNotFound));
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn old_harness_cleanup_preserves_a_published_replacement() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    execution
        .agent_definitions()
        .create(context(), create())
        .await
        .unwrap();
    let original = execution
        .harnesses
        .harness(&talos_agent::ProviderInstanceKey::Shared(
            AgentProviderKind::Kernel,
        ))
        .unwrap();
    let replacement = execution
        .harnesses
        .harness(&talos_agent::ProviderInstanceKey::Agent("agent-id".into()))
        .unwrap();
    let route = talos_agent::ProviderInstanceKey::Shared(AgentProviderKind::Kernel);
    let routes = crate::agents::InstanceHarnesses::new(vec![(route.clone(), original.clone())]);
    routes.replace(vec![(route.clone(), replacement.clone())]);
    routes.remove_if_same(&route, &original);
    assert!(Arc::ptr_eq(&routes.harness(&route).unwrap(), &replacement));
    routes.remove_if_same(&route, &replacement);
    assert!(routes
        .harness(&route)
        .err()
        .unwrap()
        .is_code(ErrorCode::ProviderUnavailable));
    execution.shutdown().await.unwrap();
}

#[tokio::test]
async fn workspace_documents_share_io_with_isolated_agent_roots() {
    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;
    let agent = execution
        .agent_definitions()
        .create(context(), create())
        .await
        .unwrap();
    let manager = execution.manager();
    let mut agent_version = None;
    for target in [None, Some(agent.agent_id.clone())] {
        let content = if target.is_some() {
            "# Reviewer\nUse evidence."
        } else {
            "# Talo\nUser identity."
        };
        let doc = manager
            .write_workspace_doc(
                context(),
                talos_types::WorkspaceDocWriteRequest {
                    node_id: None,
                    agent_id: target.clone(),
                    kind: talos_types::WorkspaceDocKind::Identity,
                    content: content.into(),
                    expected_version: None,
                },
            )
            .await
            .unwrap()
            .doc;
        if target.is_some() {
            agent_version = doc.version_token;
        }
        let loaded = manager
            .read_workspace_doc(
                context(),
                talos_types::WorkspaceDocReadRequest {
                    node_id: None,
                    agent_id: target,
                    kind: talos_types::WorkspaceDocKind::Identity,
                },
            )
            .await
            .unwrap()
            .doc;
        assert_eq!(loaded.content, content);
    }
    manager
        .write_workspace_doc(
            context(),
            talos_types::WorkspaceDocWriteRequest {
                node_id: None,
                agent_id: Some(agent.agent_id.clone()),
                kind: talos_types::WorkspaceDocKind::Identity,
                content: "# Reviewer\nUpdated identity.".into(),
                expected_version: agent_version,
            },
        )
        .await
        .unwrap();
    let root = home.path().join("workspace-talos/owner");
    assert_eq!(
        std::fs::read_to_string(root.join("IDENTITY.md")).unwrap(),
        "# Talo\nUser identity."
    );
    assert_eq!(
        std::fs::read_to_string(root.join("agents/agent-id/IDENTITY.md")).unwrap(),
        "# Reviewer\nUpdated identity."
    );
    let memory = talos_memory::UserWorkspaceMemoryDocument::template(
        talos_memory::UserWorkspaceMemoryProducer::new(
            talos_memory::MemoryProducer::User("owner".to_string()),
            1_784_251_800,
        ),
    )
    .unwrap()
    .render()
    .unwrap();
    manager
        .write_workspace_doc(
            context(),
            talos_types::WorkspaceDocWriteRequest {
                node_id: None,
                agent_id: Some(agent.agent_id.clone()),
                kind: talos_types::WorkspaceDocKind::Memory,
                content: memory.clone(),
                expected_version: None,
            },
        )
        .await
        .unwrap();
    let loaded = manager
        .read_workspace_doc(
            context(),
            talos_types::WorkspaceDocReadRequest {
                node_id: None,
                agent_id: Some(agent.agent_id),
                kind: talos_types::WorkspaceDocKind::Memory,
            },
        )
        .await
        .unwrap();
    assert_eq!(loaded.doc.content, memory);
    assert!(!root.join("MEMORY.md").exists());
    execution.shutdown().await.unwrap();
}
