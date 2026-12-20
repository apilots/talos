use super::*;
use crate::{agent::session::BoundSession, ingress::QueueResourceBinder};
impl SessionAutomationService {
    pub(crate) async fn can_dispatch_automation(
        &self,
        id: &str,
        object: &AutomationObjectRef,
    ) -> TalosResult<bool> {
        if self.store.active_turn(id).await?.is_some()
            || self.execution.has_pending_delivery_for_session(id).await?
        {
            return Ok(false);
        }
        if self.cancelled_dispatch_boundary(id).await?.is_none() {
            return Ok(true);
        }
        self.allows_explicit_dispatch(id, object).await
    }
    pub(crate) async fn continue_goal(
        &self,
        worker: &WorkerExecution,
        auth: &NodeAuth,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
        explicit: bool,
    ) -> TalosResult<()> {
        let automation = self;
        let session = binding.context();
        if self
            .store
            .active_turn(&session.session.session_id)
            .await?
            .is_some()
            || !self
                .queue
                .list(&session.session.session_id)?
                .messages
                .is_empty()
        {
            return Ok(());
        }
        let Some(goal) = automation
            .snapshot(&session.session.session_id)
            .await?
            .goal
            .filter(|g| g.status == talos_types::GoalStatus::Active)
        else {
            return Ok(());
        };
        if !explicit
            && !self
                .can_dispatch_automation(
                    &session.session.session_id,
                    &talos_types::AutomationObjectRef::Goal {
                        goal_id: goal.id.clone(),
                    },
                )
                .await?
        {
            return Ok(());
        }
        if SessionAutomationService::goal_budget_exhausted(&goal, now) {
            automation
                .pause(&goal, talos_types::GoalPauseReason::BudgetExhausted, now)
                .await?;
            return Ok(());
        }
        if goal.latest_turn_id.is_none()
            && now
                < goal
                    .created_at
                    .saturating_add(talos_types::AUTOMATION_INITIAL_DELAY_SECONDS)
        {
            return Ok(());
        }
        let expected = goal.clone();
        let result: TalosResult<_> = async {
            let input = automation
                .skill_input(session, AutomationMode::Goal, goal.objective)
                .await?;
            let _priority = worker
                .lock_queue_priority(&session.session.session_id)
                .await;
            worker
                .submit_local_input(
                    auth,
                    binding,
                    bind,
                    input,
                    Some(AutomationTurnOrigin::Goal {
                        goal_id: goal.id,
                        objective_revision: goal.objective_revision,
                    }),
                    None,
                )
                .await
        }
        .await;
        if let Err(error) = result {
            if agent_protocol::AgentAdmissionUnconfirmed::contains(&error) {
                return Err(error);
            }
            if !error.is_code(talos_error::ErrorCode::Conflict)
                && !error.is_code(talos_error::ErrorCode::ActiveTurnRunning)
            {
                let current = automation.store.goal(&expected.id).await?;
                if current.status == talos_types::GoalStatus::Active
                    && current.objective_revision == expected.objective_revision
                {
                    automation
                        .pause(&current, talos_types::GoalPauseReason::ExecutionFailed, now)
                        .await?;
                }
            }
            return Err(error);
        }

        Ok(())
    }
}
