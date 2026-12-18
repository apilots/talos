use super::*;
use crate::agent::subagent::{tests::NoCallbacks, SubagentService};
use talos_agent::test_support::{
    interrupt_params, open_journal, run_params, FakeMode, FakeProvider, TEST_AGENT_ID,
};
use talos_agent_api::AgentEventPayload;
use talos_tools::AgentControl;
use talos_types::*;

#[tokio::test]
async fn child_controls_steer_once_and_interrupt_only_the_selected_turn() {
    let home = tempfile::tempdir().unwrap();
    let config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()))
        .with_workspace_definition(talos_config::WorkspaceDefinition::new(
            "workspace-1",
            "/tmp",
        ));
    let store = open_journal(home.path()).await;
    let provider = FakeProvider::new(FakeMode::Input);
    let harness = talos_agent::create_agent_harness(
        TEST_AGENT_ID.into(),
        provider.clone(),
        store.clone(),
        Default::default(),
    );
    let execution = WorkerExecution::new(
        "embedded".into(),
        Arc::new(std::sync::RwLock::new(config)),
        vec![(TEST_AGENT_ID.into(), harness)],
    )
    .with_execution_store(store.clone());
    let auth = NodeAuth {
        node_id: "embedded".into(),
        token: "test-only".into(),
    };
    execution.install_local_auth(&auth).unwrap();
    let host = Arc::new(WorkerRpcHost {
        execution,
        binder: Arc::new(|_, _, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
        finished: CancellationToken::new(),
    });
    let client = host
        .execution
        .local_harness(
            TEST_AGENT_ID.into(),
            auth.clone(),
            uuid::Uuid::new_v4().to_string(),
            host.local_resources(),
        )
        .unwrap();
    let caller = AgentCaller {
        agent_id: TEST_AGENT_ID.into(),
        session_id: "root".into(),
        turn_id: "parent".into(),
    };
    let parent = run_params(caller.turn_ref(), "p");
    let service = SubagentService {
        session: parent.context.session.clone(),
        store: store.clone(),
        execution: Some((Arc::downgrade(&host), auth)),
        legacy: Arc::new(NoCallbacks),
    };
    let run = client.start(parent).await.unwrap();
    run.admission.permit.consume().await.unwrap();
    let target = AgentTarget::canonical("/root/child".parse().unwrap());
    let params = |id: &str| {
        let mut params = run_params(AgentTurnRef::new("child", id), id);
        params.context.tree_identity = SessionTreeIdentity::Subagent {
            tree_root_session_id: "root".into(),
            path: "/root/child".parse().unwrap(),
            parent: caller.turn_ref(),
        };
        params
    };
    let mut first = client.start(params("first")).await.unwrap();
    first.admission.permit.consume().await.unwrap();
    let send = SendSubagentMessageRequest {
        caller: caller.clone(),
        target: target.clone(),
        message: "steer".into(),
    };
    let mut stale = send.clone();
    stale.caller.turn_id = "stale".into();
    assert!(AgentControl::send_message(&service, stale)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    let accepted = AgentControl::send_message(&service, send).await.unwrap();
    assert_eq!(accepted.turn, AgentTurnRef::new("child", "first"));
    while first.events.recv().await.is_some() {}
    first.settlement.recv().await.unwrap();
    let page = client
        .read_session_events(agent_protocol::AgentSessionEventsParams {
            session: params("first").context.session,
            after_cursor: None,
            limit: 64,
        })
        .await
        .unwrap();
    assert!(!page.has_more);
    let events: Vec<_> = page.events.into_iter().map(|item| item.event).collect();
    assert_eq!(events, store.turn_events(&accepted.turn).await.unwrap());
    assert_eq!(
        events
            .iter()
            .filter(|e| matches!(e.payload, AgentEventPayload::TurnStarted(_)))
            .count(),
        1
    );
    let messages = events.iter().filter(|e| {
        matches!(&e.payload, AgentEventPayload::MessageCompleted(m) if m.message_id.starts_with("msg_"))
    });
    assert_eq!(messages.count(), 1);
    let mut next = params("next");
    next.context.history_cursor = Some(
        store
            .execution_state(&store.session_scope("child").await.unwrap().unwrap())
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    let next = client.start(next).await.unwrap();
    next.admission.permit.consume().await.unwrap();
    assert!(client
        .submit_input(talos_agent::test_support::input_params(
            &accepted.turn,
            "late"
        ))
        .await
        .is_err());
    let _ = client.interrupt(interrupt_params(accepted.turn)).await;
    assert_eq!(
        store
            .active_turn_state("child")
            .await
            .unwrap()
            .unwrap()
            .0
            .turn_id,
        "next"
    );
    let outcome = AgentControl::interrupt(
        &service,
        InterruptSubagentRequest {
            caller: caller.clone(),
            target,
        },
    )
    .await
    .unwrap()
    .outcome;
    assert!(matches!(outcome,SubagentOutcome::Interrupted{turn_id} if turn_id=="next"));
    client
        .interrupt(interrupt_params(caller.turn_ref()))
        .await
        .unwrap();
}
