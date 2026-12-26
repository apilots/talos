//! Exercise the same execution policy, queue and journal as the test RPC harness.
use crate::automation::{
    session::{AutomationCaller, SessionAutomationService},
    AutomationSkillResolver,
};
use crate::turns::{
    LocalResourceBinder, QueueResourceBinder, SessionMessageQueueService, TurnService,
};
use agent_protocol::AgentContext;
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
    turns: Arc<TurnService>,
    automation: Arc<SessionAutomationService>,
    peer: String,
}

impl AutomationHarness {
    #[cfg(test)]
    pub(crate) fn new(
        turns: Arc<TurnService>,
        automation: Arc<SessionAutomationService>,
        peer: String,
    ) -> Self {
        Self {
            turns,
            automation,
            peer,
        }
    }
    pub fn install(&self, skills: Arc<dyn AutomationSkillResolver>) {
        self.automation.set_skill_resolver(skills);
    }
    pub fn sibling(
        &self,
        queue: SessionMessageQueueService,
        skills: Arc<dyn AutomationSkillResolver>,
    ) -> Self {
        let mut turns = (*self.turns).clone();
        turns.queue = crate::turns::queue::TurnQueue::new(queue);
        turns.execution_gate = Arc::new(agent_protocol::KeyedLocks::default());
        let turns = Arc::new(turns);
        let automation = Arc::new(SessionAutomationService::new(
            self.automation.store.clone(),
            self.automation.execution.clone(),
            self.automation.sessions.clone(),
            turns.clone(),
            skills,
        ));
        if let Some(store) = self.automation.agent_store() {
            automation.set_agent_metadata(store);
        }
        Self {
            turns,
            automation,
            peer: self.peer.clone(),
        }
    }
    pub fn with_session_owner(&self, owner: talos_run_control::SessionOwner) -> Self {
        let mut turns = (*self.turns).clone();
        let mut sessions = (*turns.sessions).clone();
        sessions.ownership = Arc::new(std::sync::RwLock::new(
            crate::sessions::SessionExecutionOwnership {
                owner: Some(owner),
                peer_id: turns.core.peer_id(),
            },
        ));
        turns.core.ownership = sessions.ownership.clone();
        turns.sessions = Arc::new(sessions);
        turns.execution_gate = Arc::new(agent_protocol::KeyedLocks::default());
        let turns = Arc::new(turns);
        let skills = self
            .automation
            .resolver
            .read()
            .expect("skill resolver lock")
            .clone();
        let automation = Arc::new(SessionAutomationService::new(
            self.automation.store.clone(),
            self.automation.execution.clone(),
            turns.sessions.clone(),
            turns.clone(),
            skills,
        ));
        if let Some(store) = self.automation.agent_store() {
            automation.set_agent_metadata(store);
        }
        Self {
            turns,
            automation,
            peer: self.peer.clone(),
        }
    }
    fn policy(&self) -> &SessionAutomationService {
        &self.automation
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
            .execute(&self.context(id).await?, action, AutomationCaller::User)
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
            .scan(&self.context(id).await?, now, lease)
            .await
    }
    pub async fn scan_all(&self, now: i64) -> TalosResult<()> {
        let binder: LocalResourceBinder =
            Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
        self.policy().scan_automation_at(&binder, now).await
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
            .turns
            .core
            .bind_session(self.context(id).await?, &self.peer)?;
        self.policy()
            .continue_goal(
                &binding,
                &Self::binder(),
                chrono::Utc::now().timestamp(),
                explicit,
            )
            .await
    }
    pub async fn dispatch(&self, id: &str) -> TalosResult<()> {
        let binding = self
            .turns
            .core
            .bind_session(self.context(id).await?, &self.peer)?;
        self.policy()
            .advance_loop_queue(&binding, &Self::binder())
            .await
    }
}
