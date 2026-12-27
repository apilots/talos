//! Authenticate the product request and route it to the local Session automation service.
use crate::{Actor, ServiceResult, TalosService};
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

    async fn automation_context(
        &self,
        actor: &Actor,
        id: &str,
    ) -> ServiceResult<agent_protocol::AgentContext> {
        let _store = self.product_automation_store()?;
        let session = self.access.load_session(actor, id).await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        self.sessions
            .build_prepared_agent_context(&session, AgentTurnRef::new(&session.id, ""), None)
            .await
    }

    pub async fn session_automation(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionAutomationSnapshot> {
        self.automation()?
            .authorized_snapshot(
                self.automation_context(actor, session_id).await?,
                &actor.user_id,
            )
            .await
    }

    pub async fn execute_automation(
        &self,
        actor: &Actor,
        request: AutomationRequest,
    ) -> ServiceResult<AutomationControlResult> {
        let context = match self.automation_context(actor, &request.session_id).await {
            Ok(context) => Some(context),
            Err(error)
                if error.is_code(talos_error::ErrorCode::ResourceNotFound)
                    && matches!(
                        &request.action,
                        AutomationAction::Goal {
                            action: GoalAction::Create { .. }
                        } | AutomationAction::Loop {
                            action: LoopAction::Create { .. }
                        }
                    ) =>
            {
                None
            }
            Err(error) => return Err(error),
        };
        // Only an in-process foreground owner can progress work without a scheduler.
        if actor.request_origin.is_remote()
            && matches!(
                &request.action,
                AutomationAction::Goal {
                    action: GoalAction::Create { .. } | GoalAction::Resume { .. }
                } | AutomationAction::Loop {
                    action: LoopAction::Create { .. }
                }
            )
            && !self
                .session_automation
                .as_ref()
                .is_some_and(|automation| automation.has_automation_scheduler())
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "The selected host cannot schedule Session automation.",
            ));
        }
        let automation = self.automation()?;
        let context = if let Some(context) = context {
            context
        } else {
            Box::pin(self.initialize_routine_primary(actor, &request.session_id)).await?;
            self.automation_context(actor, &request.session_id).await?
        };
        // Keep the execution state machine off the nested HTTP dispatch stack.
        Box::pin(automation.execute_action(context, &actor.user_id, request.action)).await
    }

    /// Advance only the object whose foreground command is still running.
    pub async fn advance_foreground_automation(
        &self,
        actor: &Actor,
        session_id: &str,
        object: &AutomationObjectRef,
    ) -> ServiceResult<()> {
        self.advance_foreground_automation_at(
            actor,
            session_id,
            object,
            chrono::Utc::now().timestamp(),
        )
        .await
    }

    pub(super) async fn advance_foreground_automation_at(
        &self,
        actor: &Actor,
        session_id: &str,
        object: &AutomationObjectRef,
        now: i64,
    ) -> ServiceResult<()> {
        self.product_automation_store()?;
        if actor.request_origin.is_remote() {
            return Err(TalosError::authorization_denied());
        }
        let binder = self.turns.live_resource_binder()?;
        self.access.load_session_binding(actor, session_id).await?;
        // A foreground observer may switch Sessions after an occurrence was
        // reserved. Finish this admission and release its queue reservation.
        let automation = self.automation()?.clone();
        let object = object.clone();
        let session_id = session_id.to_owned();
        self.turns
            .run_foreground_admission(async move {
                automation
                    .scan_session_for(&session_id, &binder, now, Some(&object))
                    .await
            })
            .await
    }

    pub async fn list_automation(
        &self,
        actor: &Actor,
        request: AutomationListRequest,
    ) -> ServiceResult<AutomationListResponse> {
        let store = self.product_automation_store()?;
        let automation = self.automation()?;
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
            let request = &request;
            async move {
                let context = self.automation_context(actor, &key).await?;
                automation
                    .authorized_list(context, &actor.user_id, request)
                    .await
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
