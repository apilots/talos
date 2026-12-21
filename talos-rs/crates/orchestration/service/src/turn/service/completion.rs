//! Product completion effects shared by live execution and durable recovery.

use super::*;

impl TurnService {
    pub(super) fn spawn_turn_completion(
        &self,
        identity: AgentTurnRef,
        execution_node_id: &str,
        completion: oneshot::Receiver<TalosResult<AgentRunSettlement>>,
        ownership: Option<talos_run_control::SessionLease>,
    ) {
        let observation_stop = self.execution.observation_stop(execution_node_id);

        let turn_service = self.clone();
        self.execution.spawn_delivery(async move {
            let completed = tokio::select! {
                biased;
                _ = observation_stop.cancelled() => return,
                completed = completion => completed,
            };
            let needs_delivery = match completed {
                Ok(Ok(settlement)) => {
                    if let AgentRunSettlement::Finished {
                        result: Err(error), ..
                    } = settlement
                    {
                        talos_logging::report_error(&error);
                    }
                    false
                }
                Ok(Err(error)) => {
                    turn_service
                        .execution
                        .report_warning(&identity, error)
                        .await;
                    true
                }
                Err(error) => {
                    turn_service
                        .execution
                        .report_warning(
                            &identity,
                            TalosError::internal_with_source(
                                "Agent Timeline writer stopped before completion",
                                error,
                            ),
                        )
                        .await;
                    true
                }
            };
            turn_service
                .observe_queued_successor(&identity.session_id)
                .await;
            if !needs_delivery {
                match turn_service
                    .finish_pending_delivery(&identity.session_id)
                    .await
                {
                    Ok(true) => return,
                    Ok(false) => {}
                    Err(error) => {
                        turn_service
                            .execution
                            .report_warning(
                                &identity,
                                error.context("apply committed Worker settlement effects"),
                            )
                            .await
                    }
                }
            }
            drop(ownership);

            turn_service
                .retry_worker_delivery(&identity.session_id, needs_delivery)
                .await;
        });
    }

    pub(super) async fn retry_worker_delivery(&self, session_id: &str, mut needs_delivery: bool) {
        let retry_stop = self.execution.delivery_stop();
        // Only failed deliveries reach this loop. Release admission during backoff.
        let mut delay = std::time::Duration::from_secs(1);
        loop {
            tokio::select! {
                biased;
                _ = retry_stop.cancelled() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            delay = (delay * 2).min(std::time::Duration::from_secs(30));
            let _lease = match self.pin_session(session_id) {
                Ok(lease)
                    if lease
                        .as_ref()
                        .is_none_or(talos_run_control::SessionLease::can_reconcile) =>
                {
                    lease
                }
                Ok(_) => continue,
                Err(error) if error.is_code(talos_error::ErrorCode::SessionHeld) => continue,
                Err(error) => {
                    talos_logging::report_error(&error);
                    continue;
                }
            };
            if self.execution.has_live_execution(session_id) {
                continue;
            }
            if needs_delivery {
                match self.execution.sessions.load_binding(session_id).await {
                    Ok(Some(session)) => match self.refresh_worker_state(&session).await {
                        Ok(_) => needs_delivery = false,
                        Err(error) => {
                            talos_logging::report_error(&error);
                            continue;
                        }
                    },
                    Ok(None) => return,
                    Err(error) => {
                        talos_logging::report_error(&error);
                        continue;
                    }
                }
            }
            match self.finish_pending_delivery(session_id).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => talos_logging::report_error(&error),
            }
        }
    }

    async fn finish_pending_delivery(&self, session_id: &str) -> TalosResult<bool> {
        self.recover_worker_settlements(session_id).await?;
        Ok(self
            .execution
            .event_service
            .pending_worker_settlements(session_id)
            .await?
            .is_empty())
    }

    pub(crate) async fn reconcile_worker_events(&self, session_id: &str) -> TalosResult<()> {
        let _ownership = self.pin_session(session_id)?;
        let Some(record) = self.execution.sessions.load_binding(session_id).await? else {
            return Ok(());
        };
        self.refresh_worker_state(&record).await?;
        self.settle_pending_if_idle(session_id).await
    }

    /// Reading durable state can make the Worker commit an orphan terminal. Project
    /// *after* that read so this request sees the new fact, without dispatching effects.
    pub(crate) async fn refresh_worker_state(
        &self,
        record: &SessionRecord,
    ) -> TalosResult<(
        agent_protocol::AgentSessionContext,
        Option<agent_protocol::SessionExecutionState>,
    )> {
        self.execution
            .sessions
            .ensure_execution_supported(&record.id)
            .await?;
        let context = self
            .execution
            .sessions
            .build_agent_session_context(record)
            .await?;
        let state = self
            .execution
            .coordinator
            .read_session_execution_state(context.clone())
            .await?;
        self.execution.deliver_events(&context).await?;
        Ok((context, state))
    }

    pub(crate) async fn settle_pending_if_idle(&self, session_id: &str) -> TalosResult<()> {
        if !self.execution.has_live_execution(session_id) {
            self.recover_worker_settlements(session_id).await?;
        }
        Ok(())
    }

    /// Acknowledge presentation only after applying the owning Worker’s outstanding effects.
    pub(crate) async fn recover_worker_settlements(&self, session_id: &str) -> TalosResult<()> {
        let pending = self
            .execution
            .event_service
            .pending_worker_settlements(session_id)
            .await?;
        if pending.is_empty() {
            return Ok(());
        }
        let session = self
            .execution
            .sessions
            .load_binding(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::SessionNotFound,
                    "Session is unavailable.",
                )
            })?;
        for fact in pending {
            if let Err(error) = self.consume_worker_title(&session, &fact).await {
                self.execution
                    .report_settlement_warning(&fact, error)
                    .await?;
                continue;
            }
            let completion_notice = self.finish_turn(&session, &fact).await?;
            if let Some(error) = completion_notice {
                let created = self
                    .execution
                    .complete_worker_settlement_with_notice(
                        &fact.cursor,
                        talos_agent_api::TimelineSystemNotice {
                            identity: fact.identity.clone(),
                            occurred_at: fact.occurred_at,
                            notice: talos_agent_api::AgentSystemNotice {
                                level: talos_types::TalosTimelineNoticeLevel::Warning,
                                content: talos_agent_api::SystemNoticeContent::Error(
                                    error.to_api_error(),
                                ),
                            },
                        },
                    )
                    .await?;
                if created {
                    talos_logging::report_error(&error);
                }
            } else {
                if let Err(error) = self
                    .execution
                    .event_service
                    .complete_worker_settlement(&fact.cursor)
                    .await
                {
                    self.execution
                        .report_settlement_warning(&fact, error)
                        .await?;
                }
            }
        }
        Ok(())
    }

    async fn finish_turn(
        &self,
        session: &SessionRecord,
        fact: &crate::timeline::delivery::PendingEffect,
    ) -> TalosResult<Option<TalosError>> {
        if let Some(nodes) = &self.nodes {
            if let Err(error) = nodes
                .record_managed_activity(&session.execution_node_id)
                .await
            {
                self.execution
                    .report_settlement_warning(fact, error)
                    .await?;
            }
        }
        let Some(mode) = fact.registration_warning else {
            return Ok(None);
        };
        Ok(Some(TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            match mode {
                talos_types::AutomationMode::Goal => "No Goal was created in this Turn.",
                talos_types::AutomationMode::Loop => "No Loop was created in this Turn.",
            },
        )))
    }
}
