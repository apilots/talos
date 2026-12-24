use std::path::Path;
use std::sync::{Arc, RwLock};

use agent_protocol::{AgentHarness, AgentSessionEventsParams};
use talos_agent::AgentRunSettlement;
use talos_agent_api::AgentInterruptOutcome;
use talos_config::{Config, TalosPaths};
use talos_error::ErrorCode;
use talos_storage::SqliteStorage;
use talos_store::agent::{AgentStore, SqliteAgentStore};
use talos_store::node::SqliteNodeStore;
use talos_store::session::SqliteSessionStore;

use super::super::test_support::{harness_factory, TestHarness};
use super::*;
use crate::coordinator::LocalExecutionEngine;
use crate::turn_test_support::{
    input_params, interrupt_params, open_journal, run_params, FakeMode, FakeProvider,
};

fn session_record(
    id: &str,
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
) -> talos_store::session::SessionRecord {
    talos_store::session::SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: id.into(),
        provider_kind,
        bound_agent_id: bound_agent_id.map(str::to_owned),
        tree_root_session_id: None,
        title: talos_types::DEFAULT_SESSION_TITLE.into(),
        user_id: "user-1".into(),
        source_type: talos_types::talos::SessionSourceType::System,
        source_provider: talos_types::talos::SessionSourceProvider::System,
        environment: None,
        created_at: 0,
        last_activity: 0,
        message_count: 0,
        latest_turn_seq: 0,
        usage: Default::default(),
        conf: Default::default(),
        workspace_id: "default".into(),
        project_id: None,
        current_directory: None,
        pinned: false,
    }
}

async fn test_stores() -> (
    Arc<SqliteStorage>,
    Arc<SqliteSessionStore>,
    Arc<SqliteNodeStore>,
    i64,
) {
    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    talos_store::migration::run_migrations(
        storage.pool(),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    let node_store = Arc::new(SqliteNodeStore::new(&storage));
    let now = chrono::Utc::now().timestamp();
    node_store
        .upsert_local(NodeStatus::Enabled, now)
        .await
        .unwrap();
    let store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    store
        .insert_session_record(&session_record(
            "session-local",
            talos_types::AgentProviderKind::Kernel,
            None,
        ))
        .await
        .unwrap();
    (storage, store, node_store, now)
}

#[tokio::test]
async fn unavailable_local_execution_fails_explicitly() {
    let (_storage, store, node_store, _) = test_stores().await;
    let coordinator = Coordinator::new(store, node_store);

    assert!(coordinator
        .ensure_new_session_eligible(talos_types::AgentProviderKind::Kernel, None, "user-1", None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(coordinator
        .local_environment(LOCAL_COMPUTER_ID, "user-1")
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(coordinator
        .ensure_local_environment_available(LOCAL_COMPUTER_ID, "user-1")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(coordinator
        .harness(
            talos_types::AgentProviderKind::Kernel,
            None,
            "session-local",
            Some("user-1"),
        )
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::ServiceUnavailable));
}

#[tokio::test]
async fn local_eligibility_validates_agent_computer_and_session_bindings() {
    let (_storage, store, node_store, now) = test_stores().await;
    let local: Arc<dyn AgentHarness> = Arc::new(TestHarness);
    let environment = Arc::new(crate::manager::Manager::new(
        Arc::new(std::sync::RwLock::new(talos_config::Config::default())),
        None,
    ));
    let coordinator = Coordinator::with_local_execution(
        store,
        node_store.clone(),
        LocalExecution::with_factory(
            harness_factory(local.clone()),
            Some(environment),
            vec![
                LocalAgentAvailability::eligible("default"),
                LocalAgentAvailability {
                    agent_id: "disabled".into(),
                    enabled: false,
                    provider_available: true,
                },
                LocalAgentAvailability {
                    agent_id: "no-provider".into(),
                    enabled: true,
                    provider_available: false,
                },
            ],
        ),
    )
    .unwrap();

    coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("default"),
            "user-1",
            None,
        )
        .await
        .unwrap();
    coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("default"),
            "user-1",
            Some(LOCAL_COMPUTER_ID),
        )
        .await
        .unwrap();
    assert!(coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("disabled"),
            "user-1",
            Some(LOCAL_COMPUTER_ID),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("no-provider"),
            "user-1",
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ProviderUnavailable));
    assert!(coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("only-local"),
            "user-1",
            Some(LOCAL_COMPUTER_ID),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("only-local"),
            "user-1",
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("default"),
            "user-1",
            Some("z-laptop"),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("default"),
            "user-1",
            Some(" "),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(coordinator
        .local_environment(LOCAL_COMPUTER_ID, "user-1")
        .await
        .is_ok());
    assert!(coordinator
        .local_environment("z-laptop", "user-1")
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::ResourceNotFound));

    assert!(Arc::ptr_eq(
        &coordinator
            .harness(
                talos_types::AgentProviderKind::Kernel,
                None,
                "session-local",
                Some("user-1"),
            )
            .await
            .unwrap(),
        &local
    ));
    assert!(coordinator
        .harness(
            talos_types::AgentProviderKind::Kernel,
            Some("other-agent"),
            "session-local",
            Some("user-1"),
        )
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));
    assert!(coordinator
        .harness(
            talos_types::AgentProviderKind::Kernel,
            None,
            "session-local",
            Some("user-2"),
        )
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));

    node_store
        .upsert_local(NodeStatus::Disabled, now + 1)
        .await
        .unwrap();
    assert!(coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("default"),
            "user-1",
            None,
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(coordinator
        .ensure_new_session_eligible(
            talos_types::AgentProviderKind::Kernel,
            Some("default"),
            "user-1",
            Some(LOCAL_COMPUTER_ID),
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(coordinator
        .local_environment(LOCAL_COMPUTER_ID, "user-1")
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::ServiceUnavailable));
}

#[tokio::test]
async fn changing_default_binding_keeps_saved_binding_and_historical_reads_survive_retirement() {
    let home = tempfile::tempdir().unwrap();
    let config =
        Config::default().with_runtime_paths(TalosPaths::from_home(home.path().to_owned()));
    let config_lock = Arc::new(RwLock::new(config.clone()));
    let journal = open_journal(home.path()).await;
    let worktrees = Arc::new(crate::workspace::WorktreeService::new(
        journal.clone(),
        home.path().to_owned(),
    ));
    let (storage, store, node_store, _) = test_stores().await;
    let agents = SqliteAgentStore::new(storage);
    agents
        .observe(&[
            agent_protocol::AgentDefinitionObservation {
                agent_id: "alpha".into(),
                conversation_session_id: Some("saved-session".into()),
                name: "Alpha".into(),
                enabled: true,
                provider_kind: AgentProviderKind::Kernel,
                provider_available: true,
                definition_revision: 1,
                system: false,
            },
            agent_protocol::AgentDefinitionObservation {
                agent_id: "beta".into(),
                conversation_session_id: Some("beta-session".into()),
                name: "Beta".into(),
                enabled: true,
                provider_kind: AgentProviderKind::Kernel,
                provider_available: true,
                definition_revision: 1,
                system: false,
            },
        ])
        .await
        .unwrap();
    store
        .insert_session_record(&session_record(
            "saved-session",
            AgentProviderKind::Kernel,
            Some("alpha"),
        ))
        .await
        .unwrap();

    let alpha_provider = FakeProvider::new(FakeMode::Input);
    let beta_provider = FakeProvider::new(FakeMode::Release);
    let alpha_harness = crate::create_agent_harness(
        AgentProviderKind::Kernel,
        Some("alpha"),
        alpha_provider.clone(),
        journal.clone(),
        Default::default(),
    );
    let beta_harness = crate::create_agent_harness(
        AgentProviderKind::Kernel,
        Some("beta"),
        beta_provider.clone(),
        journal.clone(),
        Default::default(),
    );
    let router_routes = crate::agent::InstanceHarnesses::new(vec![
        (
            talos_agent::ProviderInstanceKey::Agent("alpha".into()),
            alpha_harness,
        ),
        (
            talos_agent::ProviderInstanceKey::Agent("beta".into()),
            beta_harness,
        ),
    ]);
    let environment: Arc<dyn agent_protocol::NodeEnvironment> = Arc::new(
        crate::manager::Manager::new(config_lock.clone(), Some(home.path().to_owned()))
            .with_execution_history(journal.clone())
            .with_worktrees(worktrees.clone()),
    );
    let engine =
        crate::execution::ExecutionEngine::new(LOCAL_COMPUTER_ID.into(), config_lock, Vec::new())
            .with_execution_store(journal.clone())
            .with_environment(environment.clone())
            .with_runtime_routes(router_routes.clone(), worktrees);
    let coordinator_id = uuid::Uuid::new_v4().to_string();
    let bind: crate::execution::LocalResourceBinder =
        Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));

    let coordinator = Coordinator::with_local_execution(
        store,
        node_store,
        LocalExecution::with_engine(
            LocalExecutionEngine {
                engine: engine.clone(),
                coordinator_id: coordinator_id.clone(),
                bind,
            },
            Some(environment),
            vec![
                LocalAgentAvailability::eligible("alpha"),
                LocalAgentAvailability::eligible("beta"),
            ],
        ),
    )
    .unwrap();

    let mut params = run_params(
        talos_types::AgentTurnRef::new("saved-session", "turn-1"),
        "msg-1",
    );
    params.context.session.provider_kind = AgentProviderKind::Kernel;
    params.context.session.bound_agent_id = Some("alpha".into());
    params.context.session.workspace = config
        .workspaces
        .resolve(&config.talos_paths(), "default", "user-1")
        .unwrap();

    // Mismatched Agent or Workspace user is rejected.
    let mut wrong_agent = params.clone();
    wrong_agent.context.session.bound_agent_id = Some("beta".into());
    assert!(coordinator
        .start(wrong_agent)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));
    let mut wrong_user = params.clone();
    wrong_user.context.session.workspace.user_id = "user-2".into();
    assert!(coordinator
        .start(wrong_user)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));

    let execution = coordinator.start(params.clone()).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    alpha_provider.wait_started().await;

    // Input and interruption target the saved `alpha` binding, never `beta`.
    let mut wrong_input = input_params(&params.context.identity(), "msg-wrong");
    wrong_input.bound_agent_id = Some("beta".into());
    assert!(coordinator
        .submit_input(wrong_input)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::PermissionDenied));
    let mut input = input_params(&params.context.identity(), "msg-2");
    input.bound_agent_id = Some("alpha".into());
    coordinator
        .submit_input(input)
        .await
        .unwrap()
        .permit
        .consume()
        .await
        .unwrap();
    assert!(matches!(
        execution.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    // Second Turn interrupted via saved binding.
    let mut turn2 = run_params(
        talos_types::AgentTurnRef::new("saved-session", "turn-2"),
        "msg-3",
    );
    turn2.context.session = params.context.session.clone();
    turn2.context.history_cursor = Some(
        coordinator
            .read_session_execution_state(params.context.session.clone())
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    let execution2 = coordinator.start(turn2.clone()).await.unwrap();
    execution2.admission.permit.consume().await.unwrap();
    alpha_provider.wait_started().await;
    let mut bad_interrupt = interrupt_params(turn2.context.identity());
    bad_interrupt.bound_agent_id = Some("beta".into());
    assert!(coordinator
        .interrupt(bad_interrupt)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let mut interrupt = interrupt_params(turn2.context.identity());
    interrupt.bound_agent_id = Some("alpha".into());
    assert_eq!(
        coordinator.interrupt(interrupt).await.unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    let _ = execution2.settlement.recv().await.unwrap();

    // Maintenance (`clear_session` / `close_session`) uses saved binding.
    let state = coordinator
        .read_session_execution_state(params.context.session.clone())
        .await
        .unwrap()
        .unwrap();
    coordinator
        .clear_session(params.context.session.clone(), state.history_cursor.clone())
        .await
        .unwrap();
    let cleared = coordinator
        .read_session_execution_state(params.context.session.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(cleared.history_cursor.history_generation, 1);
    coordinator
        .close_session(
            params.context.session.clone(),
            cleared.history_cursor.clone(),
        )
        .await
        .unwrap();

    // Retire the Agent definition route (`alpha` removed from live harnesses); authorized historical reads and session retirement still succeed.
    let beta_only = router_routes
        .harness(&talos_agent::ProviderInstanceKey::Agent("beta".into()))
        .unwrap();
    router_routes.replace(vec![(
        talos_agent::ProviderInstanceKey::Agent("beta".into()),
        beta_only,
    )]);
    assert!(engine
        .harness(&talos_agent::ProviderInstanceKey::Agent("alpha".into()))
        .is_err());

    let events = coordinator
        .read_session_events(AgentSessionEventsParams {
            session: params.context.session.clone(),
            after_cursor: None,
            limit: 64,
        })
        .await
        .unwrap();
    assert!(events.events.is_empty());
    let retired_state = coordinator
        .read_session_execution_state(params.context.session.clone())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(retired_state.history_cursor.history_generation, 1);

    coordinator
        .retire_session(params.context.session.clone(), retired_state.history_cursor)
        .await
        .unwrap();
    assert!(journal.is_retired("saved-session").await.unwrap());
}

#[tokio::test]
async fn fork_session_history_replays_when_target_is_bound_after_source_deletion() {
    let home = tempfile::tempdir().unwrap();
    let config =
        Config::default().with_runtime_paths(TalosPaths::from_home(home.path().to_owned()));
    let config_lock = Arc::new(RwLock::new(config.clone()));
    let journal = open_journal(home.path()).await;
    let worktrees = Arc::new(crate::workspace::WorktreeService::new(
        journal.clone(),
        home.path().to_owned(),
    ));
    let (_storage, store, node_store, _) = test_stores().await;
    store
        .insert_session_record(&session_record(
            "source-session",
            AgentProviderKind::Kernel,
            None,
        ))
        .await
        .unwrap();

    let alpha_provider = FakeProvider::new(FakeMode::Release);
    let alpha_harness = crate::create_agent_harness(
        AgentProviderKind::Kernel,
        None,
        alpha_provider.clone(),
        journal.clone(),
        Default::default(),
    );
    let router_routes = crate::agent::InstanceHarnesses::new(vec![(
        talos_agent::ProviderInstanceKey::Shared(AgentProviderKind::Kernel),
        alpha_harness,
    )]);
    let environment: Arc<dyn agent_protocol::NodeEnvironment> = Arc::new(
        crate::manager::Manager::new(config_lock.clone(), Some(home.path().to_owned()))
            .with_execution_history(journal.clone())
            .with_worktrees(worktrees.clone()),
    );
    let engine =
        crate::execution::ExecutionEngine::new(LOCAL_COMPUTER_ID.into(), config_lock, Vec::new())
            .with_execution_store(journal.clone())
            .with_environment(environment.clone())
            .with_runtime_routes(router_routes, worktrees);
    let coordinator_id = uuid::Uuid::new_v4().to_string();
    let bind: crate::execution::LocalResourceBinder =
        Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));

    let coordinator = Coordinator::with_local_execution(
        store.clone(),
        node_store,
        LocalExecution::with_engine(
            LocalExecutionEngine {
                engine,
                coordinator_id,
                bind,
            },
            Some(environment),
            Vec::new(),
        ),
    )
    .unwrap();

    let workspace = config
        .workspaces
        .resolve(&config.talos_paths(), "default", "user-1")
        .unwrap();
    let mut start_params = run_params(
        talos_types::AgentTurnRef::new("source-session", "turn-1"),
        "msg-1",
    );
    start_params.context.session.provider_kind = AgentProviderKind::Kernel;
    start_params.context.session.bound_agent_id = None;
    start_params.context.session.workspace = workspace.clone();
    let execution = coordinator.start(start_params.clone()).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    alpha_provider.wait_started().await;
    alpha_provider.release.notify_one();
    assert!(matches!(
        execution.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    let source = start_params.context.session;
    let target = AgentSessionContext {
        session_id: "target-session".into(),
        ..source.clone()
    };
    let fork_params = agent_protocol::AgentSessionForkParams {
        source: source.clone(),
        target: target.clone(),
        at_turn_id: "turn-1".into(),
    };

    // Initial fork resolves source when target is not yet persisted in session_store.
    let cutoff = coordinator
        .fork_session_history(fork_params.clone())
        .await
        .unwrap();
    assert!(cutoff > 0);

    // Persist target binding, then delete source from session_store.
    store
        .insert_session_record(&session_record(
            "target-session",
            AgentProviderKind::Kernel,
            None,
        ))
        .await
        .unwrap();
    assert!(store.delete_session_record("source-session").await.unwrap());

    // Mismatched provider_kind or workspace.user_id is still rejected.
    let mut mismatched_provider = fork_params.clone();
    mismatched_provider.target.provider_kind = AgentProviderKind::Codex;
    assert!(coordinator
        .fork_session_history(mismatched_provider)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));

    let mut mismatched_user = fork_params.clone();
    mismatched_user.target.workspace.user_id = "user-2".into();
    assert!(coordinator
        .fork_session_history(mismatched_user)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));

    let mut wrong_bound_provider = fork_params.clone();
    wrong_bound_provider.source.provider_kind = AgentProviderKind::Codex;
    wrong_bound_provider.target.provider_kind = AgentProviderKind::Codex;
    assert!(coordinator
        .fork_session_history(wrong_bound_provider)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));

    let mut wrong_bound_user = fork_params.clone();
    wrong_bound_user.source.workspace.user_id = "user-2".into();
    wrong_bound_user.target.workspace.user_id = "user-2".into();
    assert!(coordinator
        .fork_session_history(wrong_bound_user)
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));

    // Idempotent replay succeeds via target binding even after source deletion.
    let replay_cutoff = coordinator.fork_session_history(fork_params).await.unwrap();
    assert_eq!(replay_cutoff, cutoff);
}
