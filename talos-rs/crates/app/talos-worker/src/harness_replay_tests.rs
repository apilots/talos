use crate::{TalosWorker, TalosWorkerResources};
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
    crate::test_support::configure_model(&mut config);
    // Lazy ports deliberately have no server: a journal lookup must not use them.
    let resources = Arc::new(crate::WorkerSessionResources::new(
        agent_client::AgentSessionDataClient::connect(
            "https://127.0.0.1:1",
            agent_client::AgentTlsTrust::SystemRoots,
            NodeAuth {
                node_id: "worker".into(),
                token: "test-only".into(),
            },
        )
        .await
        .unwrap(),
    ));
    let worker = TalosWorker::build(
        config.clone(),
        TalosWorkerResources {
            attachment_reader: resources.clone(),
            tool_image_store: resources,
            agent_control: None,
            automation_control: None,
            swarm_control: None,
        },
    )
    .await
    .unwrap();
    let (agent_id, harness) = &worker.harnesses()[0];
    let scope = AgentSessionContext {
        definition: None,
        agent_id: agent_id.clone(),
        session_id: "journal-replay".into(),
        workspace: config.resolve_workspace("workspace-1", "user-1").unwrap(),
    };
    let mut params = crate::test_support::run_params(&config, scope.clone(), "input-1");
    params
        .context
        .model_selection
        .resolve_reasoning(params.context.configured_model().unwrap())
        .unwrap();
    let store = worker.execution_store();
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
    // Match the effective owner context even if the caller supplies a different path.
    params.context.model = None;
    params.context.session.workspace.root = home.path().join("untrusted-root");
    let replay = harness.replay_admitted_run(params.clone()).await.unwrap();
    assert!(replay.is_some());
    drop(replay);
    params.input.message_id = "new-input".into();
    assert!(harness.replay_admitted_run(params).await.unwrap().is_none());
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
    worker.shutdown().await.unwrap();
}
