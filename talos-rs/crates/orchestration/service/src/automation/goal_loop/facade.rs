//! Public authenticated adaptation; domain policy never owns a second Turn engine.
use super::*;
use crate::automation::goal_loop::AutomationSkillResolver;
use talos_store::automation::goal_loop::DatabaseAutomationStore;
use talos_types::*;
impl TalosService {
    /// Installs real Storage and execution-node System Skill resolution once.
    /// The host must complete this before exposing automation APIs or Tool control.
    pub fn install_session_automation(
        &self,
        store: DatabaseAutomationStore,
        resolver: Arc<dyn AutomationSkillResolver>,
    ) -> ServiceResult<()> {
        self.turns.install_automation(store, resolver)
    }
    /// Install definition management for a host that owns no execution capability.
    pub fn install_session_automation_definitions(
        &self,
        store: DatabaseAutomationStore,
        resolver: Arc<dyn AutomationSkillResolver>,
    ) -> ServiceResult<()> {
        self.turns.install_automation_definitions(store, resolver)
    }
    pub fn subscribe_automation_changed(
        &self,
    ) -> ServiceResult<tokio::sync::broadcast::Receiver<AutomationChangedNotification>> {
        Ok(self.turns.automation_service()?.subscribe_changed())
    }
    pub async fn session_automation(
        &self,
        actor: &Actor,
        session_id: &str,
    ) -> ServiceResult<SessionAutomationSnapshot> {
        self.access.load_session(actor, session_id).await?;
        self.turns.automation_service()?.snapshot(session_id).await
    }
    pub async fn execute_automation(
        &self,
        actor: &Actor,
        request: AutomationRequest,
    ) -> ServiceResult<AutomationControlResult> {
        let session = self.access.load_session(actor, &request.session_id).await?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        let automation = self.turns.automation_service()?;
        let start_goal = matches!(
            request.action,
            AutomationAction::Goal {
                action: GoalAction::Create { .. } | GoalAction::Resume { .. }
            }
        );
        let created_loop = matches!(
            request.action,
            AutomationAction::Loop {
                action: LoopAction::Create { .. }
            }
        );
        if !automation.executes() && (start_goal || created_loop) {
            return Err(TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "This management entry does not own Agent execution.",
            ));
        }
        let explicit_target = match &request.action {
            AutomationAction::Goal {
                action: GoalAction::Resume { goal_id },
            } => Some(AutomationObjectRef::Goal {
                goal_id: goal_id.clone(),
            }),
            AutomationAction::Loop {
                action: LoopAction::Edit { loop_id, .. },
            } => Some(AutomationObjectRef::Loop {
                loop_id: loop_id.clone(),
            }),
            _ => None,
        };
        // Pause and Stop remain management of the saved definition. They can
        // be used from another CLI while the original owner finishes its turn.
        let _ownership = if start_goal || created_loop {
            let ownership = self.turns.pin_session(&session.id)?;
            self.turns.select_session_for_scan(&session.id);
            ownership
        } else {
            None
        };
        let cancelled_boundary = if start_goal || created_loop || explicit_target.is_some() {
            if self.turns.uses_embedded_queue_priority(&session) {
                self.turns.refresh_active_turn(&session).await?;
            }
            automation.cancelled_dispatch_boundary(&session.id).await?
        } else {
            None
        };
        let before = self
            .message_queue
            .list(&session.id)?
            .messages
            .into_iter()
            .map(|m| m.id)
            .collect::<std::collections::HashSet<_>>();
        let mut result = automation
            .execute(
                &session,
                request.action,
                crate::automation::goal_loop::AutomationCaller::User,
            )
            .await?;
        let new_wake = self
            .message_queue
            .list(&session.id)?
            .messages
            .iter()
            .any(|m| !before.contains(&m.id));
        if automation.executes() && (start_goal || created_loop || new_wake) {
            if let Some(target) = result.created_object.clone().or(explicit_target) {
                automation.allow_explicit_dispatch(&session.id, target, cancelled_boundary);
            }
            let progression: ServiceResult<()> = async {
                self.turns.try_dispatch_next(&session.id).await?;
                self.turns.continue_goal(session.clone(), true).await
            }
            .await;
            if let Err(error) = progression {
                talos_logging::report_error(&error);
            }
            result.snapshot = automation.snapshot(&session.id).await?;
        }
        Ok(result)
    }
    /// Internal model port. The host authenticates invocation scope before entry;
    /// policy verifies exact durable Session/Turn, selected mode and automatic binding.
    pub async fn execute_automation_model(
        &self,
        request: AutomationModelRequest,
    ) -> ServiceResult<AutomationControlResult> {
        if request.caller.session_id.trim().is_empty()
            || request.caller.turn_id.trim().is_empty()
            || request.caller.agent_id.trim().is_empty()
            || request.call_id.trim().is_empty()
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "A trusted caller session, turn, agent, and call identity are required.",
            ));
        }
        let session = self
            .sessions
            .load_record(&request.caller.session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Automation Session was not found.",
                )
            })?;
        if session.agent_id != request.caller.agent_id {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Session automation conflicts with an existing definition or activation.",
            ));
        }
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        self.turns.refresh_active_turn(&session).await?;
        self.turns
            .automation_service()?
            .execute(
                &session,
                request.action,
                crate::automation::goal_loop::AutomationCaller::Model {
                    caller: &request.caller,
                    call_id: &request.call_id,
                },
            )
            .await
    }
    pub async fn list_automation(
        &self,
        actor: &Actor,
        request: AutomationListRequest,
    ) -> ServiceResult<AutomationListResponse> {
        let automation = self.turns.automation_service()?;
        if let Some(id) = request.session_id.as_ref() {
            self.access.load_session(actor, id).await?;
        }
        automation.store.list(&actor.user_id, &request).await
    }

    /// Resident runtimes pick up unowned work. Foreground automation and TUI
    /// only drive their explicitly opened sessions.
    pub async fn scan_session_loops(&self, now: i64) -> ServiceResult<()> {
        let automation = self.turns.automation_service()?;
        let owner = self.turns.session_owner();
        let loop_sessions = automation.store.active_loop_sessions().await?;
        let goal_sessions = automation.store.active_goal_sessions().await?;
        let sessions = loop_sessions
            .into_iter()
            .chain(goal_sessions)
            .collect::<std::collections::BTreeSet<_>>();
        for id in sessions {
            let result: ServiceResult<()> = async {
                if !self.turns.includes_session_in_scan(&id) {
                    return Ok(());
                }
                let Some(session) = self.sessions.load_record(&id).await? else {
                    return Ok(());
                };
                match self.sessions.ensure_execution_supported(&session.id).await {
                    Err(error) if error.is_code(talos_error::ErrorCode::InvalidRequest) => {
                        return Ok(())
                    }
                    result => result?,
                }
                let ownership = if let Some(owner) = owner.as_ref() {
                    let lease = match owner.pin(&session.id) {
                        Ok(lease) => lease,
                        Err(error) if error.is_code(talos_error::ErrorCode::SessionHeld) => {
                            return Ok(());
                        }
                        Err(error) => return Err(error),
                    };
                    self.turns.recover_if_orphan(&session).await?;
                    Some(lease)
                } else {
                    None
                };
                if self.turns.uses_embedded_queue_priority(&session) {
                    self.turns.refresh_active_turn(&session).await?;
                }
                automation.scan(&session, now, ownership.as_ref()).await?;
                self.turns.try_dispatch_next(&id).await?;
                self.turns.continue_goal(session, false).await?;
                Ok(())
            }
            .await;
            // One unavailable execution node must not starve unrelated Sessions.
            // The scan owns reporting; absence does not mutate business state.
            if let Err(error) = result {
                talos_logging::report_error(&error);
            }
        }
        Ok(())
    }
    /// Reuses original recovery and the Worker idle boundary on reconnection.
    /// Never sweeps Goals at startup or reconstructs lost in-memory work.
    pub async fn reconcile_session_goal(&self, session_id: &str) -> ServiceResult<()> {
        let Some(automation) = self.turns.installed_automation() else {
            return Ok(());
        };
        if !automation.executes() {
            return Ok(());
        }
        if !automation
            .snapshot(session_id)
            .await?
            .goal
            .is_some_and(|goal| goal.status == GoalStatus::Active)
            || self
                .turns
                .canonical_active_turn(session_id)
                .await?
                .is_some()
        {
            return Ok(());
        }
        let session = self
            .sessions
            .load_record(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Automation Session was not found.",
                )
            })?;
        self.sessions
            .ensure_execution_supported(&session.id)
            .await?;
        if self
            .sessions
            .remote_active_target(&session)
            .await?
            .is_some()
        {
            return Ok(());
        }
        match self.sessions.ensure_worker_idle(&session).await {
            Ok(_) => {}
            Err(error) if error.is_code(talos_error::ErrorCode::ActiveTurnRunning) => {
                return Ok(());
            }
            Err(error) => return Err(error),
        }
        self.turns.continue_goal(session, false).await
    }
}
