//! The owner consumes committed Worker facts even when no client is attached.
use super::*;
use crate::{agent::session::BoundSession, ingress::QueueResourceBinder, WorkerRpcHost};
use agent_protocol::SessionScanScope;

impl WorkerRpcHost {
    pub fn set_automation_scan_scope(&self, scope: SessionScanScope) {
        if let Ok(service) = self.execution.automation_service() {
            *service.scope.lock().expect("automation scan scope") = (scope, None);
        }
    }
    pub(crate) fn start_automation(self: &Arc<Self>, auth: NodeAuth) {
        let weak = Arc::downgrade(self);
        let stopped = self.finished.clone();
        tokio::spawn(async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            timer.tick().await;
            loop {
                tokio::select! { _=stopped.cancelled()=>return,_=timer.tick()=>{} }
                let Some(host) = weak.upgrade() else { return };
                if let Err(error) = host
                    .execution
                    .scan_automation_at(&host.binder, &auth, chrono::Utc::now().timestamp())
                    .await
                {
                    talos_logging::report_error(&error);
                }
            }
        });
    }
}
impl WorkerExecution {
    pub(super) async fn scan_automation_at(
        &self,
        binder: &crate::ingress::AgentInvocationResourceBinder,
        local: &NodeAuth,
        now: i64,
    ) -> TalosResult<()> {
        let worker = self;
        let service = worker.automation_service()?;
        let (scope, selected) = service.scope.lock().expect("automation scan scope").clone();
        if scope == SessionScanScope::Disabled {
            return Ok(());
        }
        let mut ids = service
            .store
            .active_goal_sessions()
            .await?
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        ids.extend(service.store.active_loop_sessions().await?);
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
                let Some((owner, context, remote)) = service.store.binding(&id).await? else {
                    return Ok(());
                };
                if service.execution.is_retired(&id).await? {
                    return Ok(());
                }
                let auth = if remote {
                    let Some(auth) = worker.automation_auth(&owner) else {
                        return Ok(());
                    };
                    auth
                } else {
                    local.clone()
                };
                let _mutation = worker.automation_mutations.read().await;
                worker.authorize_queue(&auth, &context.session)?;
                let state = worker.durable_state(&context.session).await?;
                let peer = state.coordinator_id.unwrap_or_else(|| service.peer.clone());
                let binding = worker.automation_binding(&auth, context, &peer)?;
                let project_id = binding.context().project_id.clone();
                let peer = binding.peer.clone();
                let binder = binder.clone();
                let bind: QueueResourceBinder = Arc::new(move |auth, session, turn_id| {
                    let caller = agent_pb::CoordinatorCallContext {
                        coordinator_id: peer.clone(),
                        session: Some(agent_protocol::harness_pb::encode_session_context(
                            session.clone(),
                        )),
                        turn_id: Some(turn_id.to_owned()),
                        project_id: project_id.clone(),
                    };
                    binder(auth, session, Some(&caller))
                });
                worker.run_automation(&auth, &binding, &bind, now).await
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
impl WorkerExecution {
    pub(crate) async fn run_automation(
        &self,
        auth: &NodeAuth,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
    ) -> TalosResult<()> {
        let service = self.automation_service()?;
        let session = binding.context();
        let id = &session.session.session_id;
        let ownership = self.session_owner().pin(id)?;
        service.settle_pending(session).await?;
        service
            .scan(self, auth, session, now, Some(&ownership))
            .await?;
        self.advance_automation(auth, binding, bind, now, false)
            .await
    }

    pub(crate) async fn advance_automation(
        &self,
        auth: &NodeAuth,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
        explicit: bool,
    ) -> TalosResult<()> {
        self.advance_local_queue(auth, binding, bind).await?;
        self.automation_service()?
            .continue_goal(self, auth, binding, bind, now, explicit)
            .await
    }
}
