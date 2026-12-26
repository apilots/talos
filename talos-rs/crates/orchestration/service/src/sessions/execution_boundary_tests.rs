//! Execution idleness controls manager transfer independently of product copies and Sync.
use super::*;
use crate::test_support::{
    admit_empty_user_turn, canonical_event, complete_test_turn, ProjectTestEvents,
    TestExecutionEvents,
};
use agent_protocol::SessionExecutionState;
use std::sync::Mutex;
use talos_types::SessionHistoryCursor;

const SOURCE: &str = "6bdff1a0-1439-4197-a4bb-1a2316371041";
const DESTINATION: &str = "f76e548e-47b6-46dd-9aef-6441c9e89d64";

struct BoundaryState {
    state: Mutex<SessionExecutionState>,
}

async fn fixture() -> (
    super::super::SessionService,
    SessionRecord,
    Arc<BoundaryState>,
    tempfile::TempDir,
) {
    let cursor = SessionHistoryCursor {
        history_generation: 0,
        completed_turn_id: Some("finished-turn".into()),
        completed_event_sequence: 42,
    };
    let (store, projects) = sqlite_stores().await;
    let boundary = Arc::new(BoundaryState {
        state: Mutex::new(SessionExecutionState {
            history_cursor: cursor.clone(),
            active_turn: None,
            coordinator_id: Some(SOURCE.into()),
            handoff_ready: false,
        }),
    });
    let home = tempfile::tempdir().unwrap();
    let mut config = config_with_model("anthropic", "test-model")
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()));
    config.apply_derived_paths();
    let environment = Arc::new(crate::computer::Manager::new(
        Arc::new(std::sync::RwLock::new(config)),
        Some(home.path().into()),
    ));
    let state_reader = boundary.clone();
    let mut capabilities = crate::turns::ExecutionCapabilities::with_environment(environment);
    capabilities.test_fixture_mut().test_faults = Some(Arc::new(
        crate::test_support::runtime::TestExecutionFaults {
            read_state_fault: Some(Arc::new(move |_| {
                let state = state_reader.state.lock().unwrap().clone();
                Box::pin(async move { Ok(Some(state)) })
            })),
            ..Default::default()
        },
    ));
    let service = super::super::SessionService::new(store.clone(), projects, None, &capabilities);
    service.set_coordinator_id(DESTINATION.into());
    let record = service
        .create_session(create_session_params(source(), "default", None))
        .await
        .unwrap();
    let turn = AgentTurnRef::new(&record.id, "finished-turn");
    let admission = admit_empty_user_turn(&store, &turn, "input").await;
    let next = admission.events.last().unwrap().event.sequence + 1;
    let metrics = (next..cursor.completed_event_sequence)
        .map(|seq| {
            canonical_event(
                turn.clone(),
                seq,
                11,
                talos_agent_api::AgentEventPayload::MetricsUpdated(Default::default()),
            )
        })
        .collect();
    store
        .project_test_events(TestExecutionEvents::new(metrics))
        .await
        .unwrap();
    complete_test_turn(&store, &turn, cursor.completed_event_sequence, 12).await;
    assert_eq!(
        service
            .product_history_generation(&record.id)
            .await
            .unwrap(),
        0
    );
    assert_eq!(boundary.state.lock().unwrap().history_cursor, cursor);
    (service, record, boundary, home)
}

#[tokio::test]
async fn idle_execution_allows_manager_transfer_without_shared_confirmation() {
    let (service, record, coordinator, _home) = fixture().await;
    assert!(!coordinator.state.lock().unwrap().handoff_ready);
    assert_eq!(
        service.prepare_execution(&record).await.unwrap().id,
        record.id
    );
}

#[tokio::test]
async fn another_managers_nonterminal_turn_blocks_transfer_until_execution_is_idle() {
    let (service, record, coordinator, _home) = fixture().await;
    coordinator.state.lock().unwrap().active_turn = Some(AgentTurnRef::new(&record.id, "active"));
    assert_eq!(
        service
            .prepare_execution(&record)
            .await
            .unwrap_err()
            .error_code(),
        talos_error::ErrorCode::ActiveTurnRunning
    );
    coordinator.state.lock().unwrap().active_turn = None;
    assert_eq!(
        service.prepare_execution(&record).await.unwrap().id,
        record.id
    );
}

#[tokio::test]
async fn matching_imported_terminal_does_not_release_a_nonterminal_execution() {
    let (service, record, coordinator, _home) = fixture().await;
    coordinator.state.lock().unwrap().active_turn =
        Some(AgentTurnRef::new(&record.id, "finished-turn"));
    assert_eq!(
        service
            .prepare_execution(&record)
            .await
            .unwrap_err()
            .error_code(),
        talos_error::ErrorCode::ActiveTurnRunning
    );
}

#[tokio::test]
async fn current_manager_retains_the_active_session_for_execution_control() {
    let (service, record, coordinator, _home) = fixture().await;
    service.set_coordinator_id(SOURCE.into());
    coordinator.state.lock().unwrap().active_turn = Some(AgentTurnRef::new(&record.id, "active"));
    assert_eq!(
        service.prepare_execution(&record).await.unwrap().id,
        record.id
    );
}

#[tokio::test]
async fn stale_product_projection_cannot_override_an_idle_execution() {
    let (service, record, coordinator, _home) = fixture().await;
    coordinator
        .state
        .lock()
        .unwrap()
        .history_cursor
        .completed_event_sequence += 1;
    assert_eq!(
        service.prepare_execution(&record).await.unwrap().id,
        record.id
    );
}

#[tokio::test]
async fn history_generation_comes_from_the_execution_store() {
    let (service, record, coordinator, _home) = fixture().await;
    coordinator
        .state
        .lock()
        .unwrap()
        .history_cursor
        .history_generation = 7;
    assert_eq!(
        service
            .product_history_generation(&record.id)
            .await
            .unwrap(),
        7
    );
}

#[tokio::test]
async fn execution_state_reads_stop_with_the_host() {
    let (store, projects) = sqlite_stores().await;
    let (service, _home) = crate::test_support::session_service(
        store,
        projects,
        config_with_model("anthropic", "test-model"),
    )
    .await;
    let scope = talos_store::test_fixtures::session();
    service
        .read_session_execution_state(scope.clone())
        .await
        .unwrap();
    service.stopped.cancel();
    assert!(service
        .read_session_execution_state(scope)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ServiceUnavailable));
}
