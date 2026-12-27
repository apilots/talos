use crate::assembly::runtime_tests::UnusedFiles;
use crate::assembly::{ExecutionRuntime, SessionResources};
use agent_protocol::*;
use std::sync::Arc;
use talos_agent_api::{AgentEvent, AgentEventPayload, AgentTurnStarted};

#[tokio::test]
async fn production_harness_replays_only_committed_commands_without_starting_work() {
    let home = tempfile::tempdir().unwrap();
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()))
        .with_workspace_definition(talos_config::WorkspaceDefinition::new(
            "workspace-1",
            home.path(),
        ));
    talos_service::test_support::config::configure_model(&mut config);
    let resources = Arc::new(UnusedFiles);
    let execution = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: resources.clone(),
            tool_image_store: resources,
            session_owner: None,
        },
    )
    .await
    .unwrap();
    let (key, harness) = &execution.harnesses()[0];
    let (provider_kind, bound_agent_id) = match key {
        talos_agent::ProviderInstanceKey::Shared(kind) => (*kind, None),
        talos_agent::ProviderInstanceKey::Agent(id) => {
            (talos_types::AgentProviderKind::Kernel, Some(id.clone()))
        }
    };
    let scope = AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        definition: None,
        provider_kind,
        bound_agent_id,
        session_id: "journal-replay".into(),
        workspace: config.resolve_workspace("workspace-1", "user-1").unwrap(),
    };
    let mut params =
        talos_service::test_support::config::run_params(&config, scope.clone(), "input-1");
    params
        .context
        .model_selection
        .resolve_reasoning(params.context.configured_model().unwrap())
        .unwrap();
    let store = execution.execution_store();
    store
        .admit(
            &scope,
            &AgentExecutionCommand::Run {
                params: Box::new(params.clone()),
            },
            vec![AgentEvent {
                identity: params.context.identity(),
                sequence: 1,
                occurred_at: 1,
                payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
            }],
            &AgentRunCheckpoint {
                last_sequence: 1,
                messages: vec![],
                metrics: Default::default(),
            },
        )
        .await
        .unwrap();
    let native_sessions = harness.capabilities().native_sessions;
    execution.shutdown().await.unwrap();
    // Match the effective owner context even if the caller supplies a different path,
    // and verify replay reads SqliteExecutionStore directly even after Harness shutdown.
    params.context.model = None;
    params.context.session.workspace.root = home.path().join("untrusted-root");
    let cfg = std::sync::RwLock::new(config);
    let replay = talos_service::test_support::replay_admitted_run(
        &store,
        Some(&cfg),
        native_sessions,
        params.clone(),
    )
    .await
    .unwrap();
    assert!(replay.is_some());
    drop(replay);
    params.input.message_id = "new-input".into();
    assert!(talos_service::test_support::replay_admitted_run(
        &store,
        Some(&cfg),
        native_sessions,
        params
    )
    .await
    .unwrap()
    .is_none());
    assert_eq!(
        store
            .read_events(AgentSessionEventsParams {
                session: scope,
                after_cursor: None,
                limit: 1,
            })
            .await
            .unwrap()
            .events
            .len(),
        1
    );
}
