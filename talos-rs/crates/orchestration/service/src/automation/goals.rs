use super::*;
use crate::turns::BoundSession;
use crate::turns::QueueResourceBinder;
impl SessionAutomationService {
    pub(crate) async fn can_dispatch_automation(
        &self,
        id: &str,
        object: &AutomationObjectRef,
    ) -> TalosResult<bool> {
        if self.store.active_turn(id).await?.is_some() {
            return Ok(false);
        }
        if self.cancelled_dispatch_boundary(id).await?.is_none() {
            return Ok(true);
        }
        self.allows_explicit_dispatch(id, object).await
    }

    pub(crate) fn automatic_before_commit(
        &self,
        origin: AutomationTurnOrigin,
    ) -> crate::turns::TurnBeforeCommit {
        let automation = self.clone();
        Box::new(move |context, _peer| {
            let id = context.session.session_id.clone();
            Box::pin(async move {
                let guard = automation.lock(&id).await;
                let object = automation_object(&origin);
                if !automation.can_dispatch_automation(&id, &object).await? {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Automation awaits an explicit request after cancellation.",
                    ));
                }
                let waiting = automation.turns.pending_inputs(&id)?;
                let human_waiting = waiting
                    .iter()
                    .any(|message| message.source == QueuedMessageSource::User);
                if human_waiting
                    || (matches!(origin, AutomationTurnOrigin::Goal { .. }) && !waiting.is_empty())
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Automatic work must wait for queued User messages.",
                    ));
                }
                Ok(Box::new(guard) as Box<dyn Send>)
            })
        })
    }

    pub(crate) async fn continue_goal(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
        explicit: bool,
    ) -> TalosResult<()> {
        self.continue_goal_for(binding, bind, now, explicit, None)
            .await
    }

    pub(super) async fn continue_goal_for(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
        explicit: bool,
        target: Option<&str>,
    ) -> TalosResult<()> {
        let session = binding.context();
        let id = &session.session.session_id;
        if self.store.active_turn(id).await?.is_some() || !self.turns.pending_inputs(id)?.is_empty()
        {
            return Ok(());
        }
        let Some(goal) = self
            .snapshot(id)
            .await?
            .goal
            .filter(|g| g.status == GoalStatus::Active && target.is_none_or(|id| id == g.id))
        else {
            return Ok(());
        };
        if self.store.routine_pending(&goal.id).await? {
            return Ok(());
        }
        if !explicit
            && !self
                .can_dispatch_automation(
                    id,
                    &AutomationObjectRef::Goal {
                        goal_id: goal.id.clone(),
                    },
                )
                .await?
        {
            return Ok(());
        }
        if Self::goal_budget_exhausted(&goal, now) {
            self.pause(&goal, GoalPauseReason::BudgetExhausted, now)
                .await?;
            return Ok(());
        }
        if goal.latest_turn_id.is_none()
            && now
                < goal
                    .created_at
                    .saturating_add(AUTOMATION_INITIAL_DELAY_SECONDS)
        {
            return Ok(());
        }
        self.reauthorize_scheduled_session(id).await?;
        let expected = goal.clone();
        let origin = AutomationTurnOrigin::Goal {
            goal_id: goal.id.clone(),
            objective_revision: goal.objective_revision,
        };
        let result: TalosResult<_> = async {
            let input = self
                .skill_input(session, AutomationMode::Goal, goal.objective)
                .await?;
            self.turns
                .submit_goal(
                    binding,
                    bind,
                    input,
                    origin.clone(),
                    self.automatic_before_commit(origin.clone()),
                )
                .await
        }
        .await;
        match result {
            Ok(_) => {
                self.forget_explicit_dispatch(id, &automation_object(&origin));
                self.emit(id);
                Ok(())
            }
            Err(error) => {
                if agent_protocol::AgentAdmissionUnconfirmed::contains(&error) {
                    return Err(error);
                }
                if !error.is_code(ErrorCode::Conflict)
                    && !error.is_code(ErrorCode::ActiveTurnRunning)
                    && !error.is_code(ErrorCode::SessionHeld)
                {
                    let current = self.store.goal(&expected.id).await?;
                    if current.status == GoalStatus::Active
                        && current.objective_revision == expected.objective_revision
                    {
                        self.pause(&current, GoalPauseReason::ExecutionFailed, now)
                            .await?;
                    }
                }
                Err(error)
            }
        }
    }
}
