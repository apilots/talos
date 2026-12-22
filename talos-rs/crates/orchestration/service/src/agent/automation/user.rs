use super::*;
use crate::agent::session::BoundSession;
use crate::execution::QueueResourceBinder;
impl WorkerExecution {
    pub(super) async fn execute_user(
        &self,
        auth: &NodeAuth,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        action: AutomationAction,
    ) -> TalosResult<AutomationControlResult> {
        let automation = self.automation_service()?;
        let session = binding.context();
        let start_goal = matches!(
            action,
            AutomationAction::Goal {
                action: GoalAction::Create { .. } | GoalAction::Resume { .. }
            }
        );
        let created_loop = matches!(
            action,
            AutomationAction::Loop {
                action: LoopAction::Create { .. }
            }
        );
        let explicit_target = match &action {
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
            Some(self.session_owner().pin(&session.session.session_id)?)
        } else {
            None
        };
        let cancelled_boundary = if start_goal || created_loop || explicit_target.is_some() {
            automation
                .cancelled_dispatch_boundary(&session.session.session_id)
                .await?
        } else {
            None
        };
        let before = self
            .message_queue
            .list(&session.session.session_id)?
            .messages
            .into_iter()
            .map(|m| m.id)
            .collect::<std::collections::HashSet<_>>();
        let mut result = automation
            .execute(self, auth, session, action, AutomationCaller::User)
            .await?;
        let new_wake = self
            .message_queue
            .list(&session.session.session_id)?
            .messages
            .iter()
            .any(|m| !before.contains(&m.id));
        if start_goal || created_loop || new_wake {
            if let Some(target) = result.created_object.clone().or(explicit_target) {
                automation.allow_explicit_dispatch(
                    &session.session.session_id,
                    target,
                    cancelled_boundary,
                );
            }
            let progression: TalosResult<()> = self
                .advance_automation(auth, binding, bind, chrono::Utc::now().timestamp(), true)
                .await;
            if let Err(error) = progression {
                talos_logging::report_error(&error);
            }
            result.snapshot = automation.snapshot(&session.session.session_id).await?;
        }
        Ok(result)
    }
}
