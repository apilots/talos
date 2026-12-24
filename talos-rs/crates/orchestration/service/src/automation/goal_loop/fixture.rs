//! Materialize fixture input on the same journal as real execution admission.
use super::*;
use crate::agent::automation::test_support::AutomationHarness;

impl TalosService {
    pub(super) fn automation_harness(&self) -> &AutomationHarness {
        self.test_runtime
            .get()
            .expect("fixture execution harness was not bound")
    }
}

pub(super) struct AutomationStore {
    product: Arc<SqliteSessionStore>,
    pub(super) journal: Arc<talos_store::SqliteExecutionStore>,
    service: TalosService,
}
impl std::ops::Deref for AutomationStore {
    type Target = SqliteSessionStore;
    fn deref(&self) -> &Self::Target {
        &self.product
    }
}
impl AutomationStore {
    pub(super) fn automation_store(&self) -> talos_store::SqliteExecutionAutomationStore {
        self.service.automation_harness().store()
    }
    pub(super) async fn active_turn(&self) -> Option<AgentTurnRef> {
        self.service
            .turns
            .reconcile_execution_events("alice")
            .await
            .unwrap();
        self.journal
            .active_turn_state("alice")
            .await
            .unwrap()
            .map(|(id, _)| id)
    }
    pub(super) async fn project_test_events(
        &self,
        batch: TestExecutionEvents,
    ) -> TalosResult<DeliveryCommit> {
        let id = batch.events[0].identity.session_id.clone();
        let events = crate::test_runtime::seed_execution_events_with_origin(
            &self.service.sessions,
            &self.product,
            &self.journal,
            batch.events,
            None,
            batch.automation_origin,
        )
        .await;
        Ok(DeliveryCommit {
            events,
            active_turn: None,
            cursor: talos_store::test_fixtures::delivery_cursor(&self.journal, &id)
                .await?
                .unwrap(),
        })
    }
}

pub(super) async fn fixture_with_skills(
    skills: impl FnOnce(&TalosService) -> Arc<dyn AutomationSkillResolver>,
) -> (TalosService, Arc<AutomationStore>) {
    let (service, product, journal) = test_application_with_execution(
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
        let record = service.sessions.load_record(id).await.unwrap().unwrap();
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
            service.automation_harness().install(skills);
        }
        service
            .automation_harness()
            .store()
            .register_session(
                &record.user_id,
                &context,
                false,
                service.automation_harness().coordinator_id(),
            )
            .await
            .unwrap();
    }
    let store = Arc::new(AutomationStore {
        product,
        journal,
        service: service.clone(),
    });
    (service, store)
}
