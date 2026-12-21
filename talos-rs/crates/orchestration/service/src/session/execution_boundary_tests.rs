//! Worker idleness controls manager transfer independently of product copies and Sync.
use super::*;
use crate::test_support::{
    admit_empty_user_turn, canonical_event, complete_test_turn, ProjectTestWorkerEvents,
    TestWorkerEvents,
};
use agent_protocol::SessionExecutionState;
use agent_protocol::{
    AgentAdmission, AgentInputParams, AgentInterruptParams, AgentRunExecution, AgentRunParams,
};
use talos_agent_api::AgentInterruptOutcome;
use talos_coordinator::{AgentCoordinator, AgentSelectionParams};
use talos_types::SessionHistoryCursor;

const SOURCE: &str = "6bdff1a0-1439-4197-a4bb-1a2316371041";
const DESTINATION: &str = "f76e548e-47b6-46dd-9aef-6441c9e89d64";

struct BoundaryCoordinator {
    state: Mutex<SessionExecutionState>,
}

async fn fixture() -> (
    super::super::SessionService,
    SessionRecord,
    Arc<BoundaryCoordinator>,
    tempfile::TempDir,
) {
    let cursor = SessionHistoryCursor {
        history_generation: 0,
        completed_turn_id: Some("finished-turn".into()),
        completed_event_sequence: 42,
    };
    let (store, projects) = sqlite_stores().await;
    let coordinator = Arc::new(BoundaryCoordinator {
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
    let service = super::super::SessionService::new(
        store.clone(),
        projects,
        config.clone(),
        crate::test_support::with_worker_environment(
            coordinator.clone(),
            Arc::new(
                talos_worker::manager::Manager::new(
                    Arc::new(std::sync::RwLock::new(config)),
                    Some(home.path().into()),
                )
                .with_execution_history(Arc::new(
                    talos_agent_store::WorkerExecutionStore::open(
                        &home.path().join("history.sqlite"),
                    )
                    .await
                    .unwrap(),
                )),
            ),
        ),
    );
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
        .project_test_events(TestWorkerEvents::new(metrics))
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
    assert_eq!(coordinator.state.lock().unwrap().history_cursor, cursor);
    (service, record, coordinator, home)
}

#[tokio::test]
async fn idle_worker_allows_manager_transfer_without_shared_confirmation() {
    let (service, record, coordinator, _home) = fixture().await;
    assert!(!coordinator.state.lock().unwrap().handoff_ready);
    assert_eq!(
        service.prepare_execution(&record).await.unwrap().id,
        record.id
    );
}

#[tokio::test]
async fn another_managers_nonterminal_turn_blocks_transfer_until_worker_is_idle() {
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
async fn matching_imported_terminal_does_not_release_a_nonterminal_worker() {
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
async fn current_manager_retains_the_active_session_for_worker_control() {
    let (service, record, coordinator, _home) = fixture().await;
    service.set_coordinator_id(SOURCE.into());
    coordinator.state.lock().unwrap().active_turn = Some(AgentTurnRef::new(&record.id, "active"));
    assert_eq!(
        service.prepare_execution(&record).await.unwrap().id,
        record.id
    );
}

#[tokio::test]
async fn stale_product_projection_cannot_override_an_idle_worker() {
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

crate::test_support::impl_noop_agent_coordinator!(BoundaryCoordinator {
    async fn read_session_execution_state(
        &self,
        _: AgentSessionContext,
    ) -> TalosResult<Option<SessionExecutionState>> {
        Ok(Some(self.state.lock().unwrap().clone()))
    }

    async fn resolve_agent(&self, _params: AgentSelectionParams) -> TalosResult<String> {
        Ok("default".to_string())
    }




    async fn interrupt(&self, _params: AgentInterruptParams) -> TalosResult<AgentInterruptOutcome> {
        Ok(AgentInterruptOutcome::Cancelled)
    }

    async fn compact_session(&self, _params: AgentContext) -> TalosResult<AgentRunExecution> {
        unreachable!("Agent compaction is outside this test scenario")
    }


});

#[tokio::test]
async fn history_generation_comes_from_the_worker() {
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
