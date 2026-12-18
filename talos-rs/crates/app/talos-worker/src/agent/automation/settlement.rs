use super::*;

const DEFAULT_GOAL_MAX_RUNTIME_SECONDS: i64 = 24 * 60 * 60;

impl SessionAutomationService {
    pub(crate) fn goal_budget_exhausted(goal: &SessionGoal, now: i64) -> bool {
        goal.token_budget
            .is_some_and(|budget| goal.tokens_used >= budget)
            || now
                >= goal
                    .created_at
                    .saturating_add(DEFAULT_GOAL_MAX_RUNTIME_SECONDS)
    }

    pub(crate) async fn settle_pending(&self, session: &AgentContext) -> TalosResult<()> {
        let id = &session.session.session_id;
        let _guard = self.lock(id).await;
        for event in self.store.pending_settlements(Some(id)).await? {
            let metrics = self
                .execution
                .settlement(&event.identity)
                .await?
                .filter(|(fact, _)| fact.sequence == event.sequence)
                .map(|(_, s)| match s {
                    agent_protocol::AgentExecutionSettlement::Finished { metrics, .. }
                    | agent_protocol::AgentExecutionSettlement::WaitingForInput {
                        metrics, ..
                    } => metrics,
                });
            let notice = match self
                .settle_locked(session, &event, metrics.as_ref())
                .await?
            {
                AutomationSettlement::Applied => None,
                AutomationSettlement::MissingRegistration(mode) => Some(mode),
            };
            self.store.mark_settled(&event, notice).await?;
        }
        Ok(())
    }
    pub(super) async fn settle_locked(
        &self,
        session: &AgentContext,
        event: &AgentEvent,
        metrics: Option<&AgentRunMetrics>,
    ) -> TalosResult<super::AutomationSettlement> {
        let _changed = SettlementChanged {
            policy: self,
            session: &session.session.session_id,
        };
        let now = chrono::Utc::now().timestamp();
        let origin = self.store.origin(&event.identity).await?;
        // A Skill request can finish without registering a definition. Only
        // admitted or tool-bound Goal inputs own a token budget.
        if matches!(origin, Some(AutomationTurnOrigin::Goal { .. })) {
            let observed = if metrics.is_none() {
                self.store.observed_metrics(&event.identity).await?
            } else {
                None
            };
            if let Some(metrics) = metrics.or(observed.as_ref()) {
                self.store
                    .account_usage(&event.identity, metrics.usage.total_tokens.into(), now)
                    .await?;
            }
        }
        let declaration = self
            .declarations
            .lock()
            .expect("automation declarations")
            .remove(&turn_key(&event.identity));
        let waiting = matches!(event.payload, AgentEventPayload::WaitingForInput(_));
        let failed = match &event.payload {
            AgentEventPayload::TurnFailed(f) => Some(f.error.code),
            _ => None,
        };
        let normal = matches!(event.payload, AgentEventPayload::TurnCompleted(_));
        if !waiting && !normal && failed.is_none() {
            return Ok(super::AutomationSettlement::Applied);
        }
        if normal && origin.is_none() {
            if let Some(input) = self.store.initial_user_input(&event.identity).await? {
                if let Some(mode) = explicit_automation_mode(&input)? {
                    if mode == AutomationMode::Loop
                        && self.store.has_loop_activation(&event.identity).await?
                    {
                        return Ok(super::AutomationSettlement::Applied);
                    }
                    // The execution outcome is already committed. The original
                    // completion owner commits this notice with its receipt
                    // without rewriting the Turn or creating a task.
                    return Ok(super::AutomationSettlement::MissingRegistration(mode));
                }
            }
        }
        if let Some(origin) = origin.as_ref() {
            self.forget_explicit_dispatch(&session.session.session_id, &automation_object(origin));
        }
        if let Some(goal) = self.store.snapshot(&session.session.session_id).await?.goal {
            let current_work = matches!(
                origin.as_ref(),
                Some(AutomationTurnOrigin::Goal { goal_id, objective_revision })
                    if goal_id == &goal.id
                        && *objective_revision == goal.objective_revision
                        && goal.latest_turn_id.as_deref().is_none_or(|turn_id| turn_id == event.identity.turn_id)
            );
            if current_work && goal.status == GoalStatus::Active && (waiting || failed.is_some()) {
                self.pause(
                    &goal,
                    if waiting {
                        GoalPauseReason::WaitingForUser
                    } else if failed == Some(ErrorCode::Cancelled) {
                        GoalPauseReason::UserCancelled
                    } else {
                        GoalPauseReason::ExecutionFailed
                    },
                    now,
                )
                .await?;
            }
        }
        match origin {
            Some(AutomationTurnOrigin::Goal {
                goal_id,
                objective_revision,
            }) if normal => {
                let goal = self.store.goal(&goal_id).await?;
                if goal.status != GoalStatus::Active
                    || goal.objective_revision != objective_revision
                {
                    return Ok(super::AutomationSettlement::Applied);
                }
                // Registration is bound to the Input but has admitted no work yet.
                let registered = goal.latest_turn_id.is_none();
                if let Some(Declaration::Goal {
                    goal_id: id,
                    revision,
                    evidence,
                }) = declaration
                {
                    if id == goal.id && revision == goal.objective_revision {
                        let mut next = goal.clone();
                        next.status = GoalStatus::Complete;
                        next.completion_evidence = Some(evidence);
                        next.updated_at = now;
                        self.store.replace_goal(&goal, &next).await?;
                        return Ok(super::AutomationSettlement::Applied);
                    }
                }
                if Self::goal_budget_exhausted(&goal, now) {
                    self.pause(&goal, GoalPauseReason::BudgetExhausted, now)
                        .await?;
                } else if let Some(metrics) = metrics {
                    if !registered
                        && (metrics.tool_calls == 0 || !self.goal_has_work_tool(event).await?)
                    {
                        self.pause(&goal, GoalPauseReason::NoProgress, now).await?;
                    }
                }
            }
            Some(AutomationTurnOrigin::Loop {
                loop_id,
                config_revision,
                occurrence_id,
            }) => {
                let task = match self.store.loop_task(&loop_id).await {
                    Ok(task) => task,
                    Err(e) if e.is_code(ErrorCode::ResourceNotFound) => {
                        return Ok(super::AutomationSettlement::Applied)
                    }
                    Err(e) => return Err(e),
                };
                if task.status != LoopStatus::Active
                    || task.latest_turn_id.as_deref() != Some(event.identity.turn_id.as_str())
                {
                    return Ok(super::AutomationSettlement::Applied);
                }
                if waiting || failed.is_some() {
                    self.stop(
                        &task,
                        if waiting {
                            LoopStopReason::WaitingForUser
                        } else if failed == Some(ErrorCode::Cancelled) {
                            LoopStopReason::UserCancelled
                        } else {
                            LoopStopReason::ExecutionFailed
                        },
                        None,
                        now,
                    )
                    .await?;
                    return Ok(super::AutomationSettlement::Applied);
                }
                if normal {
                    // A duplicate terminal callback cannot replace a known schedule
                    // or recreate a subsequent occurrence. A fast Turn can finish
                    // before the current occurrence is acknowledged and removed.
                    if task.next_due_at.is_some() || self.queue.list(&session.session.session_id)?.messages.iter()
                        .any(|message| matches!(&message.source, QueuedMessageSource::Loop { loop_id, occurrence_id: queued } if loop_id == &task.id && queued != &occurrence_id))
                    {
                        return Ok(super::AutomationSettlement::Applied);
                    }
                    let mut next = task.clone();
                    next.updated_at = now;
                    match task.schedule {
                        LoopSchedule::FixedInterval { minutes } => {
                            next.next_due_at = Some(next_due(event.occurred_at, minutes)?);
                            self.store.replace_loop(&task, &next).await?;
                        }
                        LoopSchedule::ModelDecided {}
                            if config_revision != task.config_revision =>
                        {
                            next.next_due_at = Some(now);
                            self.store.replace_loop(&task, &next).await?;
                            // The owner scan will claim this immediately due occurrence.
                        }
                        LoopSchedule::ModelDecided {} => match self
                            .store
                            .loop_decision(&event.identity)
                            .await?
                        {
                            Some(LoopWakeDecision::Continue {
                                delay_minutes,
                                reason,
                            }) => {
                                next.next_due_at =
                                    Some(next_due(event.occurred_at, delay_minutes)?);
                                next.reason = Some(reason);
                                self.store.replace_loop(&task, &next).await?;
                            }
                            Some(LoopWakeDecision::Stop { reason }) => {
                                self.stop(&task, LoopStopReason::ModelStopped, Some(reason), now)
                                    .await?;
                            }
                            _ if metrics.is_some() => {
                                self.stop(&task, LoopStopReason::MissingDecision, None, now)
                                    .await?
                            }
                            _ => {} // Recovered records do not prove the live model omitted a decision.
                        },
                    }
                }
            }
            _ => {}
        }
        Ok(super::AutomationSettlement::Applied)
    }
    /// Inspect existing committed facts only. Control reads/decisions are not
    /// business progress; ordinary Tool calls retain the original progress policy.
    async fn goal_has_work_tool(&self, terminal: &AgentEvent) -> TalosResult<bool> {
        let mut progressed = false;
        for record in self.execution.turn_events(&terminal.identity).await? {
            if record.sequence > terminal.sequence {
                continue;
            }
            let work_tool = match record.payload {
                AgentEventPayload::MessageBlockCompleted(completed) => {
                    is_business_tool_call(&completed.block)
                }
                AgentEventPayload::MessageCompleted(message)
                    if message.role == AgentMessageRole::Agent =>
                {
                    message.blocks.iter().any(is_business_tool_call)
                }
                _ => false,
            };
            progressed |= work_tool;
        }
        Ok(progressed)
    }

    pub(crate) async fn scan(
        &self,
        worker: &WorkerExecution,
        auth: &NodeAuth,
        session: &AgentContext,
        now: i64,
        ownership: Option<&talos_run_control::SessionLease>,
    ) -> TalosResult<()> {
        let _gate = self.lock(&session.session.session_id).await;
        if ownership.is_some_and(talos_run_control::SessionLease::can_reconcile) {
            self.heal_stuck_loops(session, now).await?;
        }
        for task in self
            .store
            .loops(&session.session.session_id)
            .await?
            .into_iter()
            .filter(|l| l.status == LoopStatus::Active)
        {
            if task.next_due_at.is_some_and(|due| due <= now) {
                self.enqueue_loop(worker, auth, session, &task).await?;
            }
        }
        Ok(())
    }

    /// A claimed occurrence that never started is not replayed. The next
    /// interval is written only while this process holds the session lock.
    async fn heal_stuck_loops(&self, session: &AgentContext, now: i64) -> TalosResult<()> {
        if self
            .store
            .active_turn(&session.session.session_id)
            .await?
            .is_some()
        {
            return Ok(());
        }
        for task in self.store.loops(&session.session.session_id).await? {
            if task.status != LoopStatus::Active || task.next_due_at.is_some() {
                continue;
            }
            if self
                .loop_is_queued(&session.session.session_id, &task.id)
                .await?
            {
                continue;
            }
            let task = if let Some(terminal) = self.store.pending_loop_terminal(&task.id).await? {
                self.settle_locked(session, &terminal, None).await?;
                let settled = self.store.loop_task(&task.id).await?;
                if settled.status != LoopStatus::Active
                    || settled.next_due_at.is_some()
                    || self
                        .loop_is_queued(&session.session.session_id, &task.id)
                        .await?
                {
                    continue;
                }
                settled
            } else {
                task
            };
            let minutes = match &task.schedule {
                LoopSchedule::FixedInterval { minutes } => (*minutes).max(1),
                LoopSchedule::ModelDecided {} => 1,
            };
            let mut next = task.clone();
            next.next_due_at = Some(next_due(now, minutes)?);
            match self.store.replace_loop(&task, &next).await {
                Ok(()) => self.emit(&session.session.session_id),
                Err(error) if error.is_code(ErrorCode::Conflict) => {}
                Err(error) => return Err(error),
            }
        }
        Ok(())
    }

    async fn loop_is_queued(&self, session_id: &str, loop_id: &str) -> TalosResult<bool> {
        Ok(self.queue.list(session_id)?.messages.iter().any(|message| {
            matches!(
                &message.source,
                QueuedMessageSource::Loop { loop_id: id, .. } if id == loop_id
            )
        }))
    }
}

fn is_business_tool_call(block: &talos_agent_api::AgentMessageBlock) -> bool {
    matches!(&block.content, AgentMessageBlockContent::ToolCall(call) if call.name != "automation")
}

struct SettlementChanged<'a> {
    policy: &'a SessionAutomationService,
    session: &'a str,
}
impl Drop for SettlementChanged<'_> {
    fn drop(&mut self) {
        self.policy.emit(self.session);
    }
}
