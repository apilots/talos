//! Exercise the same execution policy, queue and journal as the test RPC harness.
use crate::automation::{
    session::{AutomationCaller, SessionAutomationService},
    AutomationSkillResolver,
};
use crate::turns::{
    AgentExecutionDriver, LocalResourceBinder, QueueResourceBinder, SessionMessageQueueService,
};
use agent_protocol::{AgentContext, SessionScanScope};
use std::sync::Arc;
use talos_agent_api::{AgentEvent, AgentRunMetrics, AgentUserInput};
use talos_error::{TalosError, TalosResult};
use talos_store::SqliteExecutionAutomationStore;
use talos_types::{
    AutomationAction, AutomationChangedNotification, AutomationControlResult, AutomationMode,
    AutomationModelRequest,
};
#[derive(Clone)]
pub struct AutomationHarness {
    execution: AgentExecutionDriver,
    peer: String,
}

impl AutomationHarness {
    #[cfg(test)]
    pub(crate) fn new(execution: AgentExecutionDriver, peer: String) -> Self {
        Self { execution, peer }
    }
    pub fn install(&self, skills: Arc<dyn AutomationSkillResolver>) {
        let journal = self.execution.execution_store.clone().unwrap();
        assert!(self
            .execution
            .automation
            .set(SessionAutomationService::new(
                SqliteExecutionAutomationStore::new(journal.clone()),
                journal,
                self.execution.message_queue.clone(),
                skills
            ))
            .is_ok());
    }
    pub fn sibling(
        &self,
        queue: SessionMessageQueueService,
        skills: Arc<dyn AutomationSkillResolver>,
    ) -> Self {
        let mut next = self.clone();
        next.execution.automation = Default::default();
        next.execution.message_queue = queue;
        next.install(skills);
        next
    }
    pub fn with_session_owner(&self, owner: talos_run_control::SessionOwner) -> Self {
        let mut next = self.clone();
        next.execution.session_owner = Arc::new(std::sync::RwLock::new(Some(owner)));
        next
    }
    fn policy(&self) -> &SessionAutomationService {
        self.execution.automation_service().unwrap()
    }
    pub fn coordinator_id(&self) -> &str {
        &self.peer
    }
    pub fn store(&self) -> SqliteExecutionAutomationStore {
        self.policy().store.clone()
    }
    async fn context(&self, id: &str) -> TalosResult<AgentContext> {
        self.store()
            .binding(id)
            .await?
            .map(|v| v.1)
            .ok_or_else(TalosError::authorization_denied)
    }
    pub async fn model(
        &self,
        request: AutomationModelRequest,
    ) -> TalosResult<AutomationControlResult> {
        let ctx = self.context(&request.caller.session_id).await?;
        self.policy()
            .execute(
                &self.execution,
                &ctx,
                request.action,
                AutomationCaller::Model {
                    caller: &request.caller,
                    call_id: &request.call_id,
                },
            )
            .await
    }
    pub async fn user(
        &self,
        id: &str,
        action: AutomationAction,
    ) -> TalosResult<AutomationControlResult> {
        self.policy()
            .execute(
                &self.execution,
                &self.context(id).await?,
                action,
                AutomationCaller::User,
            )
            .await
    }
    pub async fn settle(
        &self,
        event: &AgentEvent,
        metrics: Option<&AgentRunMetrics>,
    ) -> TalosResult<Option<AutomationMode>> {
        let id = &event.identity.session_id;
        let _gate = self.policy().lock(id).await;
        self.policy()
            .settle_locked(&self.context(id).await?, event, metrics)
            .await?;
        self.store().mark_settled(event).await?;
        Ok(
            match self.policy().execution.settlement(&event.identity).await? {
                Some((
                    saved,
                    agent_protocol::AgentExecutionSettlement::Finished {
                        missing_registration,
                        ..
                    },
                )) if saved.sequence == event.sequence => missing_registration,
                _ => None,
            },
        )
    }
    pub async fn scan(
        &self,
        id: &str,
        now: i64,
        lease: Option<&talos_run_control::SessionLease>,
    ) -> TalosResult<()> {
        self.policy()
            .settle_pending(&self.context(id).await?)
            .await?;
        self.policy()
            .scan(&self.execution, &self.context(id).await?, now, lease)
            .await
    }
    pub async fn scan_all(&self, now: i64) -> TalosResult<()> {
        let binder: LocalResourceBinder =
            Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
        self.execution.scan_automation_at(&binder, now).await
    }
    pub fn scope(&self, scope: SessionScanScope) {
        *self.policy().scope.lock().unwrap() = (scope, None);
    }
    pub fn select(&self, id: &str) {
        self.policy().select(id);
    }
    pub async fn lock(&self, id: &str) -> tokio::sync::OwnedMutexGuard<()> {
        self.policy().lock(id).await
    }
    pub fn subscribe(&self) -> tokio::sync::broadcast::Receiver<AutomationChangedNotification> {
        self.policy().subscribe_changed()
    }
    pub async fn skill_input(
        &self,
        id: &str,
        mode: AutomationMode,
        text: String,
    ) -> TalosResult<AgentUserInput> {
        self.policy()
            .skill_input(&self.context(id).await?, mode, text)
            .await
    }
    fn binder() -> QueueResourceBinder {
        Arc::new(|_, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }))
    }
    pub async fn continue_goal(&self, id: &str, explicit: bool) -> TalosResult<()> {
        let binding = self
            .execution
            .bind_session(self.context(id).await?, &self.peer)?;
        self.policy()
            .continue_goal(
                &self.execution,
                &binding,
                &Self::binder(),
                chrono::Utc::now().timestamp(),
                explicit,
            )
            .await
    }
    pub async fn dispatch(&self, id: &str) -> TalosResult<()> {
        let binding = self
            .execution
            .bind_session(self.context(id).await?, &self.peer)?;
        self.execution
            .advance_local_queue(&binding, &Self::binder())
            .await
    }
}
