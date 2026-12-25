//! Authenticate the product request and route it to the local Session automation service.
use crate::{Actor, ServiceResult, TalosService};
use agent_protocol::{AutomationCommandAction as Action, AutomationReply};
use talos_agent_api::AgentTurnRef;
use talos_store::automation::goal_loop::SqliteAutomationStore;
use talos_types::*;

impl TalosService {
    pub fn install_session_automation(&self, store: SqliteAutomationStore) -> ServiceResult<()> {
        self.product_automation
            .set(store)
            .map_err(|_| TalosError::internal("Session automation is already installed."))
    }

    pub(crate) fn automation(
        &self,
    ) -> ServiceResult<&std::sync::Arc<crate::automation::SessionAutomationService>> {
        self.session_automation.as_ref().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Execution automation journal unavailable.",
            )
        })
    }

    fn product_automation_store(&self) -> ServiceResult<&SqliteAutomationStore> {
        self.product_automation.get().ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Session automation is unavailable.",
            )
        })
    }

    async fn automation_request(
        &self,
        actor: &Actor,
        id: &str,
        action: Action,
    ) -> ServiceResult<AutomationReply> {
        let _store = self.product_automation_store()?;
        let automation = self.automation()?;
        let session = self.access.load_session(actor, id).await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let context = self
            .sessions
            .build_prepared_agent_context(&session, AgentTurnRef::new(&session.id, ""), None)
            .await?;
        let peer = self.turns.core.require_peer_id()?;
        let binder = self.turns.core.default_binder();
        let bind: crate::turns::QueueResourceBinder =
            std::sync::Arc::new(move |scope, _| binder(scope));
        let validated = self
            .turns
            .core
            .validate_local_session(context.session, false)?;
        let context = agent_protocol::AgentContext {
            session: validated,
            ..context
        };
        automation
            .automation(
                context,
                &peer,
                bind,
                agent_protocol::AutomationCommand {
                    owner: session.user_id,
                    action,
                },
            )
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
            .ok_or_else(|| TalosError::internal("Execution runtime omitted automation result."))
    }

    pub async fn list_automation(
        &self,
        actor: &Actor,
        request: AutomationListRequest,
    ) -> ServiceResult<AutomationListResponse> {
        let store = self.product_automation_store()?;
        let _automation = self.automation()?;
        let id = if let Some(id) = &request.session_id {
            id.clone()
        } else {
            let node = actor
                .selected_computer
                .as_deref()
                .unwrap_or(talos_types::LOCAL_COMPUTER_ID);
            self.access.ensure_local_access(actor, node).await?;
            let Some(id) = store.list_binding(&actor.user_id, None).await? else {
                return Ok(AutomationListResponse {
                    data: vec![],
                    next_cursor: None,
                });
            };
            id
        };
        let scoped = request.session_id.is_some();
        let load = |key: String| {
            let action = Action::List(request.clone());
            async move {
                let page = self
                    .automation_request(actor, &key, action)
                    .await?
                    .list
                    .ok_or_else(|| {
                        TalosError::internal("Execution runtime omitted automation page.")
                    })?;
                Ok::<_, TalosError>(page)
            }
        };
        // A removed agent or retired transport Session is not the list owner.
        // Retry a read once on the same authorized Computer, never fan out.
        let page = match load(id.clone()).await {
            Err(e)
                if !scoped
                    && matches!(
                        e.error_code(),
                        talos_error::ErrorCode::SessionNotFound
                            | talos_error::ErrorCode::ResourceNotFound
                            | talos_error::ErrorCode::ServiceUnavailable
                    ) =>
            {
                let Some(other) = store.list_binding(&actor.user_id, Some(&id)).await? else {
                    return Err(e);
                };
                load(other).await?
            }
            result => result?,
        };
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
        store.validate_bindings(&actor.user_id, &ids).await?;
        Ok(page)
    }
}
