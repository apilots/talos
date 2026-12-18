//! Materialize fixture input on the same journal as real Worker admission.
use super::*;
use talos_worker::agent::automation::test_support::AutomationWorker;

impl TalosService {
    pub(super) fn automation_worker(&self) -> &AutomationWorker {
        self.test_worker
            .get()
            .expect("fixture Worker was not bound")
    }
}

pub(super) struct AutomationStore {
    product: Arc<DatabaseSessionStore>,
    journal: Arc<talos_agent_store::WorkerExecutionStore>,
    service: TalosService,
}
impl std::ops::Deref for AutomationStore {
    type Target = DatabaseSessionStore;
    fn deref(&self) -> &Self::Target {
        &self.product
    }
}
impl AutomationStore {
    pub(super) fn automation_store(&self) -> talos_agent_store::WorkerAutomationStore {
        self.service.automation_worker().store()
    }
    pub(super) async fn get_agent_active_turn(
        &self,
        id: &str,
    ) -> TalosResult<Option<talos_store::session::AgentActiveTurnRecord>> {
        self.service.turns.reconcile_worker_events(id).await?;
        self.product.get_agent_active_turn(id).await
    }
    pub(super) async fn project_test_events(
        &self,
        batch: TestWorkerEvents,
    ) -> TalosResult<WorkerProjectionCommit> {
        let id = batch.events[0].identity.session_id.clone();
        let events = crate::test_worker::seed_worker_events_with_origin(
            &self.service.sessions,
            &self.product,
            &self.journal,
            batch.events,
            None,
            batch.automation_origin,
        )
        .await;
        Ok(WorkerProjectionCommit {
            events,
            active_turn: self.product.get_agent_active_turn(&id).await?,
            cursor: self.product.worker_event_cursor(&id).await?.unwrap(),
        })
    }
}

pub(super) async fn fixture_with_skills(
    skills: impl FnOnce(&TalosService) -> Arc<dyn AutomationSkillResolver>,
) -> (
    TalosService,
    Arc<AutomationStore>,
    Arc<talos_agent_store::WorkerExecutionStore>,
) {
    let (service, product, journal) = test_application_with_worker(
        TestAgentExecution::fixture(TestAgentExecutionMode::Accepted),
        Arc::new(TestAgentCoordinator {}),
        configured_test_config(),
    )
    .await;
    service
        .install_session_automation(product.automation_store())
        .unwrap();
    let mut resolver = Some(skills(&service));
    for id in ["alice", "bob"] {
        service
            .create_session(
                &Actor::regular(id),
                create_session_params(id, request_source(), None),
            )
            .await
            .unwrap();
        let record = product.get_session_record(id).await.unwrap().unwrap();
        let context = service
            .sessions
            .build_agent_context(&record, AgentTurnRef::new(id, "fixture"))
            .await
            .unwrap();
        service
            .access
            .coordinator()
            .session_harness(&context.session)
            .await
            .unwrap();
        if let Some(skills) = resolver.take() {
            service.automation_worker().install(skills);
        }
        service
            .automation_worker()
            .store()
            .register_session(
                &record.user_id,
                &context,
                false,
                service.automation_worker().coordinator_id(),
            )
            .await
            .unwrap();
    }
    let store = Arc::new(AutomationStore {
        product,
        journal: journal.clone(),
        service: service.clone(),
    });
    (service, store, journal)
}
