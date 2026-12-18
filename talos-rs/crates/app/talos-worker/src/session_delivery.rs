//! Worker-local admission and reconciliation of one durable reserved Session delivery.

use std::collections::HashSet;
use std::sync::{Arc, Mutex};

use agent_protocol::{AgentAdmissionUnconfirmed, AgentRunExecution, AgentRunSettlementReceiver};
use talos_agent_store::{
    WorkerDeliveryContextResolution, WorkerDeliveryPreparedContext, WorkerDeliveryReceipt,
    WorkerDeliveryReceiptStatus, WorkerDeliverySubmissionOutcome, WorkerDeliveryTargetInfo,
};
use talos_error::{ErrorCode, SessionOwnerKind, TalosError, TalosResult};
use talos_types::SessionHistoryCursor;

use crate::{TalosWorker, WorkerRpcHost};

/// Per-Session in-flight gate serializing same-Worker `admit_reserved_delivery` attempts
/// because `SessionOwner::pin` is reentrant within a single process.
#[derive(Clone, Default)]
pub(crate) struct SessionDeliveryGate {
    in_flight: Arc<Mutex<HashSet<String>>>,
    changed: Arc<tokio::sync::Notify>,
}

impl SessionDeliveryGate {
    pub(crate) fn try_acquire(&self, session_id: &str) -> Option<SessionDeliveryInFlightGuard> {
        let mut guard = self
            .in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if !guard.insert(session_id.to_owned()) {
            return None;
        }
        Some(SessionDeliveryInFlightGuard {
            in_flight: self.in_flight.clone(),
            changed: self.changed.clone(),
            session_id: session_id.to_owned(),
        })
    }

    pub(crate) async fn acquire(&self, session_id: &str) -> SessionDeliveryInFlightGuard {
        loop {
            let notified = self.changed.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if let Some(guard) = self.try_acquire(session_id) {
                return guard;
            }
            notified.await;
        }
    }

    #[cfg(test)]
    pub(crate) fn in_flight_count(&self) -> usize {
        self.in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .len()
    }
}

pub(crate) struct SessionDeliveryInFlightGuard {
    in_flight: Arc<Mutex<HashSet<String>>>,
    changed: Arc<tokio::sync::Notify>,
    session_id: String,
}

impl Drop for SessionDeliveryInFlightGuard {
    fn drop(&mut self) {
        self.in_flight
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.session_id);
        self.changed.notify_waiters();
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SubmissionStage {
    /// Failed inside `harness.start()` before `admission.permit.consume()` was invoked.
    PreStart,
    /// Failed during or after `admission.permit.consume()` where admission may have committed.
    Consuming,
}

/// Request to admit or reconcile exactly one Worker-local reserved delivery.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WorkerAdmitDeliveryRequest {
    pub delivery_id: String,
    pub user_id: String,
    pub session_owner_kind: Option<SessionOwnerKind>,
}

/// Outcome of admitting or reconciling one Worker-local reserved delivery.
pub struct WorkerAdmitDeliveryOutcome {
    pub receipt: WorkerDeliveryReceipt,
    pub completion: Option<AgentRunSettlementReceiver>,
}

/// Owned runtime slice needed to admit/reconcile one reserved delivery without retaining
/// `GuardTasks` (preventing reference cycles with background drain tasks).
#[derive(Clone)]
pub(crate) struct DeliveryAdmissionRuntime {
    pub(crate) execution_store: Arc<talos_agent_store::WorkerExecutionStore>,
    pub(crate) delivery_gate: SessionDeliveryGate,
    pub(crate) agents: crate::definitions::AgentDefinitions,
    pub(crate) router: crate::agent::AgentRouter,
    pub(crate) config: Arc<std::sync::RwLock<talos_config::Config>>,
    pub(crate) resource_bindings: crate::resource_binding::ResourceBindings,
    pub(crate) execution_namespace: Arc<crate::startup::RuntimeLease>,
}

impl TalosWorker {
    /// Try to acquire the per-Session delivery admission gate without blocking so a cohosted
    /// embedded product owner can serialize final automation admission against local deliveries.
    pub fn try_acquire_session_delivery_gate(
        &self,
        session_id: &str,
    ) -> Option<Box<dyn Send + Sync>> {
        self.delivery_admission
            .delivery_gate
            .try_acquire(session_id)
            .map(|guard| Box::new(guard) as Box<dyn Send + Sync>)
    }

    /// Wait for the same local admission gate used by autonomous delivery drains.
    pub async fn acquire_session_delivery_gate(&self, session_id: &str) -> Box<dyn Send + Sync> {
        Box::new(
            self.delivery_admission
                .delivery_gate
                .acquire(session_id)
                .await,
        )
    }

    /// Admit and reconcile exactly one durable reserved input using the Worker's local
    /// execution store, real local Harness, and Session ownership.
    pub async fn admit_reserved_delivery(
        &self,
        request: WorkerAdmitDeliveryRequest,
    ) -> TalosResult<WorkerAdmitDeliveryOutcome> {
        let (host, auth) = self
            .ensure_local_execution(request.session_owner_kind)
            .await?;
        self.delivery_admission
            .admit_with_host(host, auth, request)
            .await
    }

    #[cfg(test)]
    async fn resolve_delivery_policy_and_context(
        &self,
        target_info: &WorkerDeliveryTargetInfo,
    ) -> WorkerDeliveryContextResolution {
        self.delivery_admission
            .resolve_delivery_policy_and_context(target_info)
            .await
    }

    #[cfg(test)]
    async fn submit_prepared_delivery(
        &self,
        host: &Arc<WorkerRpcHost>,
        auth: agent_protocol::NodeAuth,
        target_info: &WorkerDeliveryTargetInfo,
        prepared: talos_agent_store::WorkerDeliveryPreparedSubmission,
        user_id: &str,
    ) -> TalosResult<WorkerAdmitDeliveryOutcome> {
        self.delivery_admission
            .submit_prepared_delivery(host, auth, target_info, prepared, user_id)
            .await
    }

    #[cfg(test)]
    async fn reconcile_submission_error(
        &self,
        host: &Arc<WorkerRpcHost>,
        attempt: &talos_agent_store::WorkerDeliveryPreparedSubmission,
        user_id: &str,
        target_binding: &agent_protocol::AgentSessionContext,
        stage: SubmissionStage,
        error: TalosError,
    ) -> TalosResult<WorkerAdmitDeliveryOutcome> {
        self.delivery_admission
            .reconcile_submission_error(host, attempt, user_id, target_binding, stage, error)
            .await
    }
}

impl DeliveryAdmissionRuntime {
    pub(crate) async fn admit_with_host(
        &self,
        host: Arc<WorkerRpcHost>,
        auth: agent_protocol::NodeAuth,
        request: WorkerAdmitDeliveryRequest,
    ) -> TalosResult<WorkerAdmitDeliveryOutcome> {
        host.execution.authorize_caller(&auth)?;
        let target_info = self
            .execution_store
            .delivery_target_info(&request.delivery_id, &request.user_id)
            .await?;

        let Some(_in_flight) = self
            .delivery_gate
            .try_acquire(&target_info.target_session_id)
        else {
            let receipt = self
                .execution_store
                .delivery_receipt(&request.delivery_id, &request.user_id)
                .await?
                .ok_or_else(TalosError::authorization_denied)?;
            return Ok(WorkerAdmitDeliveryOutcome {
                receipt,
                completion: None,
            });
        };

        let _ownership = match host
            .execution
            .session_owner()
            .pin(&target_info.target_session_id)
        {
            Ok(lease) => lease,
            Err(error) if error.is_code(ErrorCode::SessionHeld) => {
                let receipt = self
                    .execution_store
                    .delivery_receipt(&request.delivery_id, &request.user_id)
                    .await?
                    .ok_or_else(TalosError::authorization_denied)?;
                return Ok(WorkerAdmitDeliveryOutcome {
                    receipt,
                    completion: None,
                });
            }
            Err(error) => return Err(error),
        };

        if let Some(receipt) = self
            .execution_store
            .reconcile_delivery_committed(&request.delivery_id, &request.user_id)
            .await?
        {
            return Ok(WorkerAdmitDeliveryOutcome {
                receipt,
                completion: None,
            });
        }

        let (handoff_ready, has_active_turn) = match &target_info.target_binding {
            Some(binding) => {
                let state = host.execution.durable_state_if_available(binding).await?;
                (state.handoff_ready, state.active_turn.is_some())
            }
            None => (true, false),
        };

        let default_context = self.resolve_delivery_policy_and_context(&target_info).await;

        let prepared = match self
            .execution_store
            .prepare_delivery_admission(
                &request.delivery_id,
                &request.user_id,
                handoff_ready,
                has_active_turn,
                default_context,
            )
            .await?
        {
            talos_agent_store::WorkerDeliveryPreparationOutcome::Settled(receipt)
            | talos_agent_store::WorkerDeliveryPreparationOutcome::Pending(receipt) => {
                return Ok(WorkerAdmitDeliveryOutcome {
                    receipt,
                    completion: None,
                });
            }
            talos_agent_store::WorkerDeliveryPreparationOutcome::Ready(prepared) => *prepared,
        };

        self.submit_prepared_delivery(&host, auth, &target_info, prepared, &request.user_id)
            .await
    }

    async fn submit_prepared_delivery(
        &self,
        host: &Arc<WorkerRpcHost>,
        auth: agent_protocol::NodeAuth,
        target_info: &WorkerDeliveryTargetInfo,
        prepared: talos_agent_store::WorkerDeliveryPreparedSubmission,
        user_id: &str,
    ) -> TalosResult<WorkerAdmitDeliveryOutcome> {
        let target_binding = prepared.target_binding.clone();
        let run_params = prepared.canonical_run_params();

        let expected_binding = target_binding.clone();
        let expected_context = prepared.context.clone();
        let worker = self.clone();
        let recheck_target = target_info.clone();
        let bindings = self.resource_bindings.clone();
        let namespace = self.execution_namespace.clone();
        let binder: crate::ingress::LocalResourceBinder = Arc::new(move |auth, session| {
            let bindings = bindings.clone();
            let namespace = namespace.clone();
            let auth = auth.clone();
            let session = session.clone();
            let expected_binding = expected_binding.clone();
            let expected_context = expected_context.clone();
            let worker = worker.clone();
            let recheck_target = recheck_target.clone();
            Box::pin(async move {
                match worker
                    .resolve_delivery_policy_and_context(&recheck_target)
                    .await
                {
                    WorkerDeliveryContextResolution::Ready(current_context)
                        if *current_context == expected_context => {}
                    WorkerDeliveryContextResolution::Ready(_) => {
                        return Err(TalosError::new(
                            ErrorCode::PermissionDenied,
                            "Target Session policy or environment changed after delivery preparation.",
                        ));
                    }
                    WorkerDeliveryContextResolution::PolicyDenied(reason) => {
                        return Err(TalosError::new(ErrorCode::PermissionDenied, reason));
                    }
                    WorkerDeliveryContextResolution::DeferredError(error) => return Err(error),
                }
                let guard = bindings.bind_local_delivery(&auth, &session, &expected_binding)?;
                Ok(Box::new((guard, namespace)) as Box<dyn Send>)
            })
        });

        let harness = match host.execution.local_harness(
            target_binding.agent_id.clone(),
            auth,
            host.local_coordinator_id().to_owned(),
            binder,
        ) {
            Ok(harness) => harness,
            Err(error) => {
                return self
                    .reconcile_submission_error(
                        host,
                        &prepared,
                        user_id,
                        &target_binding,
                        SubmissionStage::PreStart,
                        error,
                    )
                    .await;
            }
        };

        let execution = match harness.start(run_params).await {
            Ok(execution) => execution,
            Err(error) => {
                return self
                    .reconcile_submission_error(
                        host,
                        &prepared,
                        user_id,
                        &target_binding,
                        SubmissionStage::PreStart,
                        error,
                    )
                    .await;
            }
        };

        let AgentRunExecution {
            admission,
            events,
            settlement,
        } = execution;
        match admission.permit.consume().await {
            Ok(()) => {
                drop(events);
                let receipt = self
                    .execution_store
                    .settle_delivery_submission_outcome(
                        &prepared,
                        user_id,
                        WorkerDeliverySubmissionOutcome::KeepUncertain,
                    )
                    .await?;
                if !matches!(receipt.status, WorkerDeliveryReceiptStatus::Admitted { .. }) {
                    return Err(TalosError::internal(
                        "Admitted delivery receipt is missing.",
                    ));
                }
                Ok(WorkerAdmitDeliveryOutcome {
                    receipt,
                    completion: Some(settlement),
                })
            }
            Err(error) => {
                drop(events);
                drop(settlement);
                self.reconcile_submission_error(
                    host,
                    &prepared,
                    user_id,
                    &target_binding,
                    SubmissionStage::Consuming,
                    error,
                )
                .await
            }
        }
    }

    async fn resolve_delivery_policy_and_context(
        &self,
        target_info: &WorkerDeliveryTargetInfo,
    ) -> WorkerDeliveryContextResolution {
        let Some(binding) = target_info.target_binding.as_ref() else {
            return WorkerDeliveryContextResolution::PolicyDenied(
                "Target Session is no longer available.".to_owned(),
            );
        };
        if let Err(reason) = self
            .agents
            .policy_for_session(&binding.agent_id, &binding.session_id)
        {
            return WorkerDeliveryContextResolution::PolicyDenied(reason);
        }
        let Ok(harness) = self.router.harness(&binding.agent_id) else {
            return WorkerDeliveryContextResolution::PolicyDenied(
                "Target Agent is unavailable.".to_owned(),
            );
        };

        let latest_context = match self
            .execution_store
            .published_delivery_policy(&binding.session_id, target_info.target_generation)
            .await
        {
            Ok(Some(context)) => Some(context),
            Ok(None) => match self
                .execution_store
                .latest_session_prepared_context(&binding.session_id, target_info.target_generation)
                .await
            {
                Ok(context) => context,
                Err(error) => return WorkerDeliveryContextResolution::DeferredError(error),
            },
            Err(error) => return WorkerDeliveryContextResolution::DeferredError(error),
        };

        let config = match self.config.read() {
            Ok(guard) => guard.clone(),
            Err(_) => {
                return WorkerDeliveryContextResolution::DeferredError(TalosError::internal(
                    "Worker config lock is poisoned.",
                ));
            }
        };
        let Ok(resolved_workspace) =
            config.resolve_workspace(&binding.workspace.workspace_id, &binding.workspace.user_id)
        else {
            return WorkerDeliveryContextResolution::PolicyDenied(
                "Target Session workspace is unavailable.".to_owned(),
            );
        };
        if resolved_workspace != binding.workspace {
            return WorkerDeliveryContextResolution::PolicyDenied(
                "Target Session scope or ownership is no longer valid.".to_owned(),
            );
        }

        let model_selection = match latest_context
            .as_ref()
            .map(|ctx| ctx.model_selection.clone())
        {
            Some(selection) => selection,
            None => match talos_types::resolve_default_model_selection(&config.llm) {
                Ok(selection) => selection,
                Err(error) => return WorkerDeliveryContextResolution::DeferredError(error),
            },
        };

        let resolved_model = if !harness
            .capabilities()
            .is_some_and(|caps| caps.native_sessions)
        {
            let catalog = talos_types::resolve_model_catalog(&config.llm);
            match model_selection.clone().resolve_in_catalog(catalog) {
                Ok(model) => Some(model),
                Err(error) => return WorkerDeliveryContextResolution::DeferredError(error),
            }
        } else {
            None
        };

        WorkerDeliveryContextResolution::Ready(Box::new(WorkerDeliveryPreparedContext {
            history_cursor: Some(SessionHistoryCursor {
                history_generation: target_info.target_generation,
                completed_turn_id: None,
                completed_event_sequence: 0,
            }),
            project_id: latest_context
                .as_ref()
                .and_then(|ctx| ctx.project_id.clone()),
            working_directory: latest_context
                .as_ref()
                .and_then(|ctx| ctx.working_directory.clone()),
            environment: latest_context
                .as_ref()
                .and_then(|ctx| ctx.environment.clone()),
            model: resolved_model,
            model_selection,
            permission_mode: latest_context.as_ref().and_then(|ctx| ctx.permission_mode),
        }))
    }

    async fn restore_prepared_best_effort(
        &self,
        attempt: &talos_agent_store::WorkerDeliveryPreparedSubmission,
        user_id: &str,
    ) {
        // Best-effort cleanup on definite pre-start failure so the original error propagates.
        let _ = self
            .execution_store
            .settle_delivery_submission_outcome(
                attempt,
                user_id,
                WorkerDeliverySubmissionOutcome::RestorePrepared,
            )
            .await;
    }

    async fn reconcile_submission_error(
        &self,
        host: &Arc<WorkerRpcHost>,
        attempt: &talos_agent_store::WorkerDeliveryPreparedSubmission,
        user_id: &str,
        target_binding: &agent_protocol::AgentSessionContext,
        stage: SubmissionStage,
        error: TalosError,
    ) -> TalosResult<WorkerAdmitDeliveryOutcome> {
        if error.is_code(ErrorCode::IdempotencyConflict) {
            return Err(error);
        }
        if error.is_code(ErrorCode::Unauthenticated) || error.is_code(ErrorCode::ResourceExpired) {
            if matches!(stage, SubmissionStage::PreStart) {
                self.restore_prepared_best_effort(attempt, user_id).await;
            }
            return Err(error);
        }
        let receipt = self
            .execution_store
            .settle_delivery_submission_outcome(
                attempt,
                user_id,
                WorkerDeliverySubmissionOutcome::KeepUncertain,
            )
            .await?;
        if matches!(receipt.status, WorkerDeliveryReceiptStatus::Admitted { .. })
            || AgentAdmissionUnconfirmed::contains(&error)
        {
            return Ok(WorkerAdmitDeliveryOutcome {
                receipt,
                completion: None,
            });
        }
        if is_retryable_submission_error(&error) {
            let settlement = match stage {
                SubmissionStage::PreStart => WorkerDeliverySubmissionOutcome::RestorePrepared,
                SubmissionStage::Consuming => WorkerDeliverySubmissionOutcome::KeepUncertain,
            };
            let receipt = self
                .execution_store
                .settle_delivery_submission_outcome(attempt, user_id, settlement)
                .await?;
            return Ok(WorkerAdmitDeliveryOutcome {
                receipt,
                completion: None,
            });
        }
        if matches!(stage, SubmissionStage::Consuming)
            && error.is_code(ErrorCode::EventCursorExpired)
        {
            // Never infer absence from clear on an uncertain submission attempt.
            let receipt = self
                .execution_store
                .settle_delivery_submission_outcome(
                    attempt,
                    user_id,
                    WorkerDeliverySubmissionOutcome::KeepUncertain,
                )
                .await?;
            return Ok(WorkerAdmitDeliveryOutcome {
                receipt,
                completion: None,
            });
        }
        let Some(reason) = permanent_non_admission_reason(&error, stage) else {
            // Definite pre-start failures never reached `admission.permit.consume()`, so
            // restore `prepared` before propagating; consuming attempts stay uncertain.
            if matches!(stage, SubmissionStage::PreStart) {
                self.restore_prepared_best_effort(attempt, user_id).await;
            }
            return Err(error);
        };
        let state = match host
            .execution
            .durable_state_if_available(target_binding)
            .await
        {
            Ok(state) => state,
            Err(state_error) => {
                if matches!(stage, SubmissionStage::PreStart) {
                    self.restore_prepared_best_effort(attempt, user_id).await;
                }
                return Err(state_error);
            }
        };
        let proven_absent = state.active_turn.is_none() && state.handoff_ready;
        let settlement = match (stage, proven_absent) {
            (SubmissionStage::PreStart, true) => {
                WorkerDeliverySubmissionOutcome::RejectPreStart { reason }
            }
            (SubmissionStage::PreStart, false) => WorkerDeliverySubmissionOutcome::RestorePrepared,
            (SubmissionStage::Consuming, true) => {
                WorkerDeliverySubmissionOutcome::RejectIfProvenAbsent { reason }
            }
            (SubmissionStage::Consuming, false) => WorkerDeliverySubmissionOutcome::KeepUncertain,
        };
        let receipt = self
            .execution_store
            .settle_delivery_submission_outcome(attempt, user_id, settlement)
            .await?;
        Ok(WorkerAdmitDeliveryOutcome {
            receipt,
            completion: None,
        })
    }
}

fn is_retryable_submission_error(error: &TalosError) -> bool {
    error.is_code(ErrorCode::ActiveTurnRunning)
        || error.is_code(ErrorCode::SessionHeld)
        || error.is_code(ErrorCode::RunCleanupUnconfirmed)
        || error.is_code(ErrorCode::Timeout)
        || error.is_code(ErrorCode::ServiceUnavailable)
        || error.is_code(ErrorCode::ProviderUnavailable)
        || error.is_code(ErrorCode::Cancelled)
}

fn permanent_non_admission_reason(
    error: &TalosError,
    stage: SubmissionStage,
) -> Option<&'static str> {
    if error.is_code(ErrorCode::SessionNotFound) {
        Some("Target Session is no longer available.")
    } else if error.is_code(ErrorCode::PermissionDenied) {
        Some("Target Session scope or ownership is no longer valid.")
    } else if error.is_code(ErrorCode::ResourceNotFound) {
        Some("Target Agent is unavailable.")
    } else if error.is_code(ErrorCode::InvalidRequest) {
        Some("Delivery input could not be admitted by the target Session.")
    } else if error.is_code(ErrorCode::ContextWindowExceeded) {
        Some("Delivery input exceeds the target Session context limit.")
    } else if error.is_code(ErrorCode::SessionBudgetExceeded) {
        Some("Target Session exceeded its execution budget.")
    } else if matches!(stage, SubmissionStage::PreStart)
        && error.is_code(ErrorCode::EventCursorExpired)
    {
        Some("Target Session history was cleared.")
    } else {
        None
    }
}

#[cfg(test)]
#[path = "session_delivery_tests.rs"]
mod tests;
