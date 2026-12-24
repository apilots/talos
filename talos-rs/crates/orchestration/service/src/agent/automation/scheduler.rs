//! The owner consumes committed execution facts even when no client is attached.
use super::*;
use crate::agent::session::BoundSession;
use crate::runtime::ExecutionHost;
use crate::turn::{LocalResourceBinder, QueueResourceBinder};
use agent_protocol::SessionScanScope;

impl ExecutionHost {
    pub fn set_automation_scan_scope(&self, scope: SessionScanScope) {
        *self.scan_scope.lock().expect("automation scan scope") = scope;
        if let Some(driver) = self.driver.get() {
            if let Ok(service) = driver.automation_service() {
                *service.scope.lock().expect("automation scan scope") = (scope, None);
            }
        }
    }
    pub(crate) fn start_automation(self: &Arc<Self>) {
        if self
            .automation_started
            .swap(true, std::sync::atomic::Ordering::AcqRel)
        {
            return;
        }
        let weak = Arc::downgrade(self);
        let stopped = self.finished.clone();
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            timer.tick().await;
            loop {
                tokio::select! { _=stopped.cancelled()=>return,_=timer.tick()=>{} }
                let Some(host) = weak.upgrade() else { return };
                let Some(driver) = host.driver.get() else {
                    continue;
                };
                if let Err(error) = driver
                    .scan_automation_at(&host.binder, chrono::Utc::now().timestamp())
                    .await
                {
                    talos_logging::report_error(&error);
                }
            }
        });
    }
}
impl AgentExecutionDriver {
    pub(super) async fn scan_automation_at(
        &self,
        binder: &LocalResourceBinder,
        now: i64,
    ) -> TalosResult<()> {
        let execution = self;
        let service = execution.automation_service()?;
        let (scope, selected) = service.scope.lock().expect("automation scan scope").clone();
        if scope == SessionScanScope::Disabled {
            return Ok(());
        }
        let mut ids = service
            .store
            .active_sessions()
            .await?
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        ids.extend(
            service
                .store
                .pending_settlements(None)
                .await?
                .into_iter()
                .map(|e| e.identity.session_id),
        );

        for id in ids {
            if scope == SessionScanScope::Selected && selected.as_deref() != Some(&id) {
                continue;
            }
            let result: TalosResult<()> = async {
                let _mutation = execution.automation_mutations.read().await;
                let Some((_owner, context, _remote, peer)) = service.store.binding(&id).await?
                else {
                    return Ok(());
                };
                if service.execution.is_retired(&id).await? {
                    return Ok(());
                }
                execution.authorize_queue(&context.session)?;
                let binding = execution.automation_binding(context, &peer)?;
                let binder = binder.clone();
                let bind: QueueResourceBinder = Arc::new(move |session, _turn_id| binder(session));
                execution.run_automation(&binding, &bind, now).await
            }
            .await;
            if let Err(error) = result {
                if !error.is_code(ErrorCode::SessionHeld) {
                    talos_logging::report_error(&error);
                }
            }
        }
        Ok(())
    }
}
impl SessionAutomationService {
    pub(crate) fn select(&self, id: &str) {
        let mut scope = self.scope.lock().expect("automation scan scope");
        if scope.0 == SessionScanScope::Selected {
            scope.1 = Some(id.to_owned());
        }
    }
}
impl AgentExecutionDriver {
    pub(crate) async fn run_automation(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
    ) -> TalosResult<()> {
        let service = self.automation_service()?;
        let session = binding.context();
        let id = &session.session.session_id;
        let ownership = self
            .session_owner_opt()
            .map(|owner| owner.pin(id))
            .transpose()?;
        service.settle_pending(session).await?;
        service.scan(self, session, now, ownership.as_ref()).await?;
        self.advance_automation(binding, bind, now, false).await
    }

    pub(crate) async fn advance_automation(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
        explicit: bool,
    ) -> TalosResult<()> {
        self.advance_local_queue(binding, bind).await?;
        self.automation_service()?
            .continue_goal(self, binding, bind, now, explicit)
            .await
    }
}
