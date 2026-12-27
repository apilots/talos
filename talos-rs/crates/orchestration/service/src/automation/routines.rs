//! Apply a Primary decision before acknowledging its journal effect. The
//! admission transaction reserved pending_turn_id, so a crash between decision,
//! accounting, disposition and acknowledgement cannot start another occurrence.
use super::*;
use agent_protocol::AgentExecutionSettlement;
use talos_agent_api::{PrimaryTurnOutcomeKind as Kind, PrimaryTurnOutcomeNotice as Notice};
use talos_store::work::Terminal;

impl SessionAutomationService {
    pub(crate) async fn settle_routine(
        &self,
        terminal: &Terminal<'_>,
        notice: Option<&Notice>,
        evidence: Option<String>,
        decision: Option<LoopWakeDecision>,
    ) -> TalosResult<()> {
        self.apply_routine(terminal.offset, notice, evidence, decision)
            .await
    }

    pub(crate) async fn wait_routine(
        &self,
        fact: &crate::timeline::delivery::PendingEffect,
    ) -> TalosResult<()> {
        self.apply_routine(fact.cursor.offset, None, None, None)
            .await
    }

    async fn apply_routine(
        &self,
        offset: i64,
        notice: Option<&Notice>,
        evidence: Option<String>,
        decision: Option<LoopWakeDecision>,
    ) -> TalosResult<()> {
        let Some((source, event, settlement)) = self.store.routine_event(offset).await? else {
            return Ok(());
        };
        let Some(origin) = self.store.origin(&source).await? else {
            return Ok(());
        };
        let _gate = self.lock(&source.session_id).await;
        let now = chrono::Utc::now().timestamp();
        let metrics = match settlement {
            AgentExecutionSettlement::WaitingForInput { metrics }
            | AgentExecutionSettlement::Finished { metrics, .. } => metrics,
        };
        let waiting = matches!(event.payload, AgentEventPayload::WaitingForInput(_));
        let cancelled = matches!(&event.payload,AgentEventPayload::TurnFailed(f) if f.error.code==ErrorCode::Cancelled)
            || matches!(notice.map(|n| &n.kind), Some(Kind::Stopped));
        let failed = matches!(event.payload, AgentEventPayload::TurnFailed(_))
            || matches!(notice.map(|n| &n.kind), Some(Kind::Failed));
        let reply = source.session_id == event.identity.session_id
            && matches!(notice.map(|n| &n.kind), Some(Kind::Reply));
        self.forget_explicit_dispatch(&source.session_id, &automation_object(&origin));
        match origin {
            AutomationTurnOrigin::Goal {
                goal_id,
                objective_revision,
            } => {
                self.store
                    .account_linked_usage(
                        &event.identity,
                        &source,
                        metrics.usage.total_tokens.into(),
                        now,
                    )
                    .await?;
                let goal = self.store.goal(&goal_id).await?;
                if goal.session_id == source.session_id
                    && goal.status == GoalStatus::Active
                    && goal.objective_revision == objective_revision
                    && goal.latest_turn_id.as_deref() == Some(&source.turn_id)
                    && self.store.routine_pending(&goal_id).await?
                {
                    let reason = if waiting {
                        Some(GoalPauseReason::WaitingForUser)
                    } else if cancelled {
                        Some(GoalPauseReason::UserCancelled)
                    } else if failed {
                        Some(GoalPauseReason::ExecutionFailed)
                    } else if let Some(text) = evidence.filter(|text| {
                        reply && Self::validate_evidence(text).is_ok() && decision.is_none()
                    }) {
                        let mut next = goal.clone();
                        next.status = GoalStatus::Complete;
                        next.updated_at = now;
                        next.completion_evidence = Some(text);
                        self.store.replace_goal(&goal, &next).await?;
                        None
                    } else if Self::goal_budget_exhausted(&goal, now) {
                        Some(GoalPauseReason::BudgetExhausted)
                    } else if reply {
                        Some(GoalPauseReason::NoProgress)
                    } else {
                        None
                    };
                    if let Some(reason) = reason {
                        self.pause(&goal, reason, now).await?;
                    }
                }
            }
            AutomationTurnOrigin::Loop {
                loop_id,
                config_revision,
                ..
            } => {
                if self.store.routine_pending(&loop_id).await? {
                    let task = self.store.loop_task(&loop_id).await?;
                    if task.session_id == source.session_id
                        && task.status == LoopStatus::Active
                        && task.config_revision == config_revision
                        && task.latest_turn_id.as_deref() == Some(&source.turn_id)
                    {
                        let reason = if waiting {
                            Some(LoopStopReason::WaitingForUser)
                        } else if cancelled {
                            Some(LoopStopReason::UserCancelled)
                        } else if failed {
                            Some(LoopStopReason::ExecutionFailed)
                        } else {
                            None
                        };
                        if let Some(reason) = reason {
                            self.stop(&task, reason, None, now).await?;
                        } else if reply {
                            let valid = decision.filter(|item| {
                                Self::validate_wake(item).is_ok() && evidence.is_none()
                            });
                            self.finish_loop(
                                &task,
                                config_revision,
                                event.occurred_at,
                                valid,
                                true,
                                now,
                            )
                            .await?;
                        }
                    }
                }
            }
        }
        self.emit(&source.session_id);
        self.store.mark_settled(&event).await
    }
}
