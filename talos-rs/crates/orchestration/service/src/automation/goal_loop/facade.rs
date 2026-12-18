//! Authenticate the product request and route it to the Session's Worker.
use super::*;
use crate::agent_node::ManagedDispatch;
use agent_protocol::{WorkerAutomationAction as Action, WorkerAutomationReply};
use talos_store::automation::goal_loop::DatabaseAutomationStore;
use talos_types::*;

impl TalosService {
    pub fn install_session_automation(&self, store: DatabaseAutomationStore) -> ServiceResult<()> {
        self.turns.install_automation(store)
    }

    async fn automation_request(
        &self,
        actor: &Actor,
        id: &str,
        action: Action,
    ) -> ServiceResult<WorkerAutomationReply> {
        let session = self.access.load_session(actor, id).await?;
        let _activity = self
            .nodes
            .acquire_managed_worker(actor, &session.execution_node_id)
            .await?;
        self.turns
            .automation_route()?
            .request(&session, action)
            .await
    }

    pub async fn session_automation(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionAutomationSnapshot> {
        Ok(self
            .automation_request(actor, session_id, Action::Snapshot)
            .await?
            .snapshot)
    }

    pub async fn execute_automation(
        &self,
        actor: &Actor,
        request: AutomationRequest,
    ) -> ServiceResult<AutomationControlResult> {
        self.automation_request(actor, &request.session_id, Action::Execute(request.action))
            .await?
            .result
            .ok_or_else(|| TalosError::internal("Worker omitted automation result."))
    }

    pub async fn list_automation(
        &self,
        actor: &Actor,
        request: AutomationListRequest,
    ) -> ServiceResult<AutomationListResponse> {
        let route = self.turns.automation_route()?;
        let id = if let Some(id) = &request.session_id {
            id.clone()
        } else {
            let node = actor.selected_computer.as_deref().unwrap_or("embedded");
            self.access.ensure_worker_access(actor, node).await?;
            let Some(id) = route.store.list_binding(&actor.user_id, node).await? else {
                return Ok(AutomationListResponse {
                    data: vec![],
                    next_cursor: None,
                });
            };
            for legacy in route.store.pending_imports(&actor.user_id, node).await? {
                self.session_automation(actor, &legacy).await?;
            }
            id
        };
        let session = self.access.load_session(actor, &id).await?;
        let _activity = self
            .nodes
            .acquire_managed_worker(actor, &session.execution_node_id)
            .await?;
        let scoped = request.session_id.is_some();
        let page = route
            .request(&session, Action::List(request))
            .await?
            .list
            .ok_or_else(|| TalosError::internal("Worker omitted automation page."))?;
        let ids: Vec<_> = page
            .data
            .iter()
            .map(|entry| match entry {
                AutomationListEntry::Goal { goal } => goal.session_id.clone(),
                AutomationListEntry::Loop { loop_task } => loop_task.session_id.clone(),
            })
            .collect();
        if scoped && ids.iter().any(|other| other != &id) {
            return Err(TalosError::authorization_denied());
        }
        route
            .store
            .validate_bindings(&actor.user_id, &session.execution_node_id, &ids)
            .await?;
        Ok(page)
    }

    /// Wake only managed machines with a due Worker hint. Legacy active
    /// definitions are also offered once to their original execution owner.
    pub async fn wake_managed_automation(&self, now: i64) -> ServiceResult<()> {
        let route = self.turns.automation_route()?;
        for (id, legacy) in route.store.due_sessions(now).await? {
            if !self.turns.includes_session_in_scan(&id) {
                continue;
            }
            let result: ServiceResult<()> = async {
                let Some(session) = self.sessions.load_record(&id).await? else {
                    return Ok(());
                };
                let node = &session.execution_node_id;
                if self.nodes.is_managed_worker_node(node).await?
                    && !matches!(
                        self.nodes
                            .wake_for_managed_dispatch(&session.user_id, node)
                            .await?,
                        ManagedDispatch::Proceed
                    )
                {
                    return Ok(());
                }
                if legacy {
                    route.import_legacy(&session).await?;
                }
                Ok(())
            }
            .await;
            if let Err(error) = result {
                talos_logging::report_error(&error);
            }
        }
        Ok(())
    }
}
