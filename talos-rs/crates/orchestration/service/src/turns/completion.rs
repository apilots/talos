//! Product completion effects shared by live execution and durable recovery.

use super::TurnService;
use crate::timeline::delivery::{PendingEffect, PendingEffectKind};
use agent_protocol::AgentRunSettlement;
use talos_agent_api::AgentTurnRef;
use talos_error::{TalosError, TalosResult};
use talos_store::session::SessionBinding;
use tokio::sync::oneshot;

impl TurnService {
    /// Retain caller ownership through live execution; `consume_run` owns the
    /// single serialized post-run settlement wake so turns are never settled twice.
    pub(super) fn spawn_turn_completion(
        &self,
        identity: AgentTurnRef,
        completion: oneshot::Receiver<TalosResult<AgentRunSettlement>>,
        ownership: Option<talos_run_control::SessionLease>,
    ) {
        let turn_service = self.clone();
        self.delivery.spawn(async move {
            let completed = completion.await;
            drop(ownership);
            if let Err(error) = completed {
                turn_service
                    .report_warning(
                        &identity,
                        TalosError::internal_with_source(
                            "Agent Timeline writer stopped before completion",
                            error,
                        ),
                    )
                    .await;
                turn_service
                    .retry_execution_delivery(&identity.session_id, true)
                    .await;
            }
        });
    }

    /// Single post-run settlement wake invoked by `consume_run` after final
    /// delivery, stream removal, and completion signaling — even with no listener.
    pub(super) async fn settle_after_run(&self, identity: &AgentTurnRef, needs_delivery: bool) {
        self.finish_run_delivery(identity, needs_delivery).await;
        self.dispatch_agent_operations().await;
    }

    async fn finish_run_delivery(&self, identity: &AgentTurnRef, needs_delivery: bool) {
        self.observe_queued_successor(&identity.session_id).await;
        if !needs_delivery {
            match self.finish_pending_delivery(&identity.session_id).await {
                Ok(true) => return,
                Ok(false) => {}
                Err(error) => {
                    self.report_warning(
                        identity,
                        error.context("apply committed execution settlement effects"),
                    )
                    .await;
                }
            }
        }
        self.retry_execution_delivery(&identity.session_id, needs_delivery)
            .await;
    }

    pub(super) async fn retry_execution_delivery(
        &self,
        session_id: &str,
        mut needs_delivery: bool,
    ) {
        let retry_stop = self.delivery.stop_token();
        // Only failed deliveries reach this loop. Release admission during backoff.
        let mut delay = std::time::Duration::from_secs(1);
        loop {
            tokio::select! {
                biased;
                _ = retry_stop.cancelled() => return,
                _ = tokio::time::sleep(delay) => {}
            }
            delay = (delay * 2).min(std::time::Duration::from_secs(30));
            let lease = match self.pin_session(session_id) {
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
            if self.delivery.has_stream(session_id)
                || self.core.session_gate.is_reserved(session_id)
            {
                continue;
            }
            if needs_delivery {
                match self.sessions.load_binding(session_id).await {
                    Ok(Some(session)) => match self.refresh_execution_state(&session).await {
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
            let settled = {
                let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
                self.settle_pending_if_idle_locked(session_id).await
            };
            drop(lease);
            match settled {
                Ok(advance_primary) => {
                    if advance_primary {
                        if let Err(error) = self.advance_primary_user_queue(session_id).await {
                            talos_logging::report_error(&error);
                        }
                    }
                    match self
                        .delivery
                        .event_service
                        .pending_settlements(session_id)
                        .await
                    {
                        Ok(pending) if pending.is_empty() => return,
                        Ok(_) => {}
                        Err(error) => talos_logging::report_error(&error),
                    }
                }
                Err(error) => talos_logging::report_error(&error),
            }
        }
    }

    async fn finish_pending_delivery(&self, session_id: &str) -> TalosResult<bool> {
        self.settle_pending_if_idle(session_id).await?;
        Ok(self
            .delivery
            .event_service
            .pending_settlements(session_id)
            .await?
            .is_empty())
    }

    pub(crate) async fn reconcile_execution_events(&self, session_id: &str) -> TalosResult<()> {
        let ownership = self.pin_session(session_id)?;
        let Some(record) = self.sessions.load_binding(session_id).await? else {
            return Ok(());
        };
        self.refresh_execution_state(&record).await?;
        let advance_primary = {
            let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
            self.settle_pending_if_idle_locked(session_id).await?
        };
        drop(ownership);
        if advance_primary {
            if let Err(error) = self.advance_primary_user_queue(session_id).await {
                talos_logging::report_error(&error);
            }
        }
        Ok(())
    }

    /// Reading durable state can make the execution runtime commit an orphan terminal. Project
    /// *after* that read so this request sees the new fact, without dispatching effects.
    pub(crate) async fn refresh_execution_state(
        &self,
        record: &SessionBinding,
    ) -> TalosResult<(
        agent_protocol::AgentSessionContext,
        Option<agent_protocol::SessionExecutionState>,
    )> {
        self.sessions.ensure_execution_supported(&record.id).await?;
        let context = self.sessions.build_agent_session_context(record).await?;
        let state = self
            .core
            .read_session_execution_state(context.clone())
            .await?;
        self.deliver_events(&context).await?;
        Ok((context, state))
    }

    pub(crate) async fn settle_pending_if_idle(&self, session_id: &str) -> TalosResult<()> {
        let advance_primary = {
            let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
            self.settle_pending_if_idle_locked(session_id).await?
        };
        if advance_primary {
            if let Err(error) = self.advance_primary_user_queue(session_id).await {
                talos_logging::report_error(&error);
            }
        }
        Ok(())
    }

    /// Acknowledge presentation only after applying the execution runtime’s outstanding effects.
    pub(crate) async fn recover_pending_settlements(&self, session_id: &str) -> TalosResult<()> {
        let advance_primary = {
            let _reconcile_guard = self.reconcile_locks.for_key(session_id).write_owned().await;
            self.recover_pending_settlements_locked(session_id).await?
        };
        if advance_primary {
            if let Err(error) = self.advance_primary_user_queue(session_id).await {
                talos_logging::report_error(&error);
            }
        }
        Ok(())
    }

    pub(super) async fn settle_pending_if_idle_locked(
        &self,
        session_id: &str,
    ) -> TalosResult<bool> {
        if !self.delivery.has_stream(session_id) {
            return self.recover_pending_settlements_locked(session_id).await;
        }
        Ok(false)
    }

    /// Acknowledge presentation only after applying the execution runtime’s outstanding effects.
    /// Caller must hold `self.reconcile_locks.for_key(session_id)`.
    async fn recover_pending_settlements_locked(&self, session_id: &str) -> TalosResult<bool> {
        let pending = self
            .delivery
            .event_service
            .pending_settlements(session_id)
            .await?;
        if pending.is_empty() {
            return Ok(false);
        }
        let session = self
            .sessions
            .load_binding(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::SessionNotFound,
                    "Session is unavailable.",
                )
            })?;
        let is_primary = session.session_kind == talos_types::SessionKind::Primary
            && session.tree_root_session_id.is_none();
        let mut settled_primary_terminal = false;
        for fact in pending {
            if fact.kind == PendingEffectKind::WaitingForInput {
                if let Some(automation) = self.routine_service() {
                    automation.wait_routine(&fact).await?;
                }
                self.complete_settlement(&fact.cursor).await?;
                continue;
            }
            if session.tree_root_session_id.is_none()
                && (is_primary || session.session_kind == talos_types::SessionKind::Work)
            {
                self.settle_agent_terminal(&session, &fact).await?;
                settled_primary_terminal |= is_primary;
                continue;
            }
            if let Err(error) = self.consume_execution_title(&session, &fact).await {
                self.report_settlement_warning(&fact, error).await?;
                if is_primary {
                    settled_primary_terminal = true;
                }
                continue;
            }
            let completion_notice = Self::finish_turn(&fact);
            if let Some(error) = completion_notice {
                let created = self
                    .complete_settlement_with_notice(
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
            } else if let Err(error) = self.complete_settlement(&fact.cursor).await {
                self.report_settlement_warning(&fact, error).await?;
            }
            if is_primary {
                settled_primary_terminal = true;
            }
        }
        Ok(settled_primary_terminal)
    }

    /// Rebuild Primary context after terminal settlement and advance any queued
    /// user message ahead of internal sends or automation.
    pub(super) async fn advance_primary_user_queue(&self, session_id: &str) -> TalosResult<bool> {
        if self.core.is_management_only()
            || self.queue.messages.list(session_id)?.messages.is_empty()
        {
            return Ok(false);
        }
        let Some(record) = self.sessions.load_record(session_id).await? else {
            return Ok(false);
        };
        if record.session_kind != talos_types::SessionKind::Primary
            || record.tree_root_session_id.is_some()
        {
            return Ok(false);
        }
        let mut context = self
            .sessions
            .build_prepared_agent_context(&record, AgentTurnRef::new(session_id, ""), None)
            .await?;
        let (peer, management_only) = self.authorize_automation(&mut context)?;
        if management_only {
            return Ok(false);
        }
        let (binding, bind) = self.bind_automation_command(context, &peer).await?;
        let dispatched = self.dispatch_user_queue_if_head(&binding, &bind).await?;
        let queue = self.queue.messages.list(session_id)?;
        self.queue.publish(session_id, queue.revision);
        Ok(dispatched)
    }

    fn finish_turn(fact: &PendingEffect) -> Option<TalosError> {
        let mode = fact.registration_warning?;
        Some(TalosError::new(
            talos_error::ErrorCode::ToolExecutionFailed,
            match mode {
                talos_types::AutomationMode::Goal => "No Goal was created in this Turn.",
                talos_types::AutomationMode::Loop => "No Loop was created in this Turn.",
            },
        ))
    }
}
