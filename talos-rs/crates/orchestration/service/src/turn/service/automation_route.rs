//! Authorized transport to the bound automation owner. Product persistence
//! contains migration acknowledgments and managed wake hints only.
use super::*;
use agent_protocol::{
    AgentContext, AgentHarness, WorkerAutomationAction as Action, WorkerAutomationCommand,
    WorkerAutomationReply,
};
use talos_store::automation::goal_loop::DatabaseAutomationStore;
use talos_types::AutomationChangedNotification;
use tokio::sync::broadcast;

#[derive(Clone)]
pub(crate) struct AutomationRoute {
    execution: AgentExecutionDriver,
    pub(crate) store: DatabaseAutomationStore,
}

struct Target {
    context: AgentContext,
    harness: Arc<dyn AgentHarness>,
    owner: String,
}

impl Target {
    async fn send(&self, action: Action) -> TalosResult<WorkerAutomationReply> {
        let reply = self
            .harness
            .automation(
                self.context.clone(),
                WorkerAutomationCommand {
                    owner: self.owner.clone(),
                    action,
                },
            )
            .await?;
        let id = &self.context.session.session_id;
        if &reply.snapshot.session_id != id
            || reply
                .result
                .as_ref()
                .is_some_and(|result| &result.snapshot.session_id != id)
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(reply)
    }
}

impl TurnService {
    pub(crate) async fn select_automation_session(&self, session: &SessionRecord) {
        let Some(route) = self.automation.get() else {
            return;
        };
        if session.execution_node_id != "embedded"
            || !matches!(
                session.tree_identity,
                talos_types::SessionTreeIdentity::Primary
            )
        {
            return;
        }
        {
            let policy = self.scan_policy.read().expect("Session scan policy lock");
            if policy.scope != agent_protocol::SessionScanScope::Selected
                || policy.selected_session.as_deref() == Some(&session.id)
            {
                return;
            }
        }
        if let Err(error) = route.request(session, Action::Select).await {
            talos_logging::report_error(&error);
        }
    }

    pub(crate) fn install_automation(&self, store: DatabaseAutomationStore) -> TalosResult<()> {
        self.automation
            .set(AutomationRoute {
                execution: self.execution.clone(),
                store,
            })
            .map_err(|_| TalosError::internal("Automation route is already installed."))
    }
    pub(crate) fn automation_route(&self) -> TalosResult<&AutomationRoute> {
        self.automation.get().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Session automation is unavailable.",
            )
        })
    }

    pub(crate) async fn import_before_admission(&self, session: &SessionRecord) -> TalosResult<()> {
        if matches!(
            session.tree_identity,
            talos_types::SessionTreeIdentity::Primary
        ) {
            if let Some(route) = self.automation.get() {
                route.import_legacy(session).await?;
            }
        }
        Ok(())
    }

    pub(crate) async fn automation_notice(
        &self,
        session: &SessionRecord,
        turn: &AgentTurnRef,
    ) -> TalosResult<Option<talos_types::AutomationMode>> {
        if !matches!(
            session.tree_identity,
            talos_types::SessionTreeIdentity::Primary
        ) {
            return Ok(None);
        }
        let Some(route) = self.automation.get() else {
            return Ok(None);
        };
        Ok(route
            .request(session, Action::Notice(turn.clone()))
            .await?
            .notice)
    }
}

impl AutomationRoute {
    pub(crate) async fn import_legacy(&self, session: &SessionRecord) -> TalosResult<()> {
        if let Some(legacy) = self
            .store
            .legacy_session(&session.user_id, &session.id)
            .await?
        {
            let target = self.bind(session).await?;
            self.import(session, &target, legacy).await?;
        }
        Ok(())
    }

    async fn bind(&self, session: &SessionRecord) -> TalosResult<Target> {
        self.execution
            .sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let context = self
            .execution
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
            .await?;
        let harness = self
            .execution
            .coordinator
            .session_harness(&context.session)
            .await?;
        Ok(Target {
            context,
            harness,
            owner: session.user_id.clone(),
        })
    }
    async fn import(
        &self,
        session: &SessionRecord,
        target: &Target,
        legacy: agent_protocol::AutomationImport,
    ) -> TalosResult<()> {
        target.send(Action::Import(legacy)).await?;
        self.store
            .acknowledge_import(&session.user_id, &session.id)
            .await
    }
    async fn target(&self, session: &SessionRecord) -> TalosResult<Target> {
        let target = self.bind(session).await?;
        if let Some(legacy) = self
            .store
            .legacy_session(&session.user_id, &session.id)
            .await?
        {
            self.import(session, &target, legacy).await?;
        }
        Ok(target)
    }
    pub(crate) async fn request(
        &self,
        session: &SessionRecord,
        action: Action,
    ) -> TalosResult<WorkerAutomationReply> {
        let target = self.target(session).await?;
        target.send(action).await
    }

    /// Establish the initial snapshot before returning the subscription so
    /// an immediate edit cannot be mistaken for its baseline. Offline history
    /// remains available and reconnects never wake a sleeping machine.
    pub(crate) async fn watch(
        &self,
        session: SessionRecord,
        turns: Arc<TurnService>,
    ) -> broadcast::Receiver<AutomationChangedNotification> {
        let route = self.clone();
        let (tx, rx) = broadcast::channel(8);
        let mut target = self.target(&session).await.ok();
        let initial = match &target {
            Some(bound) => bound.send(Action::Snapshot).await.ok(),
            None => None,
        };
        tokio::spawn(async move {
            let mut previous = initial.map(|reply| (reply.revision, reply.snapshot));
            loop {
                let poll = async {
                    let bound = match &target {
                        Some(bound) => bound,
                        None => {
                            tokio::time::sleep(Duration::from_secs(5)).await;
                            target.insert(route.target(&session).await?)
                        }
                    };
                    let action = previous
                        .as_ref()
                        .map_or(Action::Snapshot, |(revision, _)| Action::Watch(*revision));
                    bound.send(action).await
                };
                let reply = tokio::select! {
                    _=tx.closed()=>return,
                    result=poll=>match result {
                        Ok(reply)=>reply,
                        Err(_)=>{target=None;continue;}
                    }
                };
                if previous
                    .as_ref()
                    .is_none_or(|(_, snapshot)| snapshot != &reply.snapshot)
                {
                    if !turns.has_local_delivery(&session.id) {
                        turns.observe_worker(&session, u64::MAX);
                    }
                    let _ = tx.send(AutomationChangedNotification {
                        session_id: session.id.clone(),
                    });
                }
                previous = Some((reply.revision, reply.snapshot));
            }
        });
        rx
    }
}
