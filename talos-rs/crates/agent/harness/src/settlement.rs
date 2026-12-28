use std::future::Future;
use std::sync::Arc;

use agent_protocol::{
    AgentAdmission, AgentAdmissionPermit, AgentHarness, AgentInputParams, AgentInterruptParams,
    AgentRunSettlement, AgentSessionContext,
};
use talos_agent::ProviderInstanceKey;
use talos_agent_api::{AgentInterruptOutcome, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::driver::{execution_unavailable, invalid_request};
use super::session_gate::{self, IngressReservation};
use super::Execution;

pub(super) type Preflight<T> = TalosResult<TalosResult<T>>;

struct ActiveInterrupt {
    harness: Arc<dyn AgentHarness>,
    cleanup_confirmed: bool,
}

type OwnedTurn = (
    Option<talos_run_control::SessionLease>,
    Box<dyn Send>,
    session_gate::Reservation,
);

/// One guard shared by the stream writer and its recovery path.
#[derive(Clone)]
pub struct TurnCleanupState(Arc<std::sync::Mutex<Option<Cleanup>>>);

struct Cleanup {
    execution: Execution,
    owned: Option<OwnedTurn>,
    ingress: Option<IngressReservation>,
    durable_continuation: bool,
}

pub(crate) fn is_primary_context(context: &agent_protocol::AgentContext) -> bool {
    context.session.session_kind == talos_types::SessionKind::Primary
        && matches!(
            context.tree_identity,
            talos_types::SessionTreeIdentity::Primary
        )
}

impl TurnCleanupState {
    pub(crate) fn new(
        execution: Execution,
        owned: Option<OwnedTurn>,
        ingress: Option<IngressReservation>,
        durable_continuation: bool,
    ) -> Self {
        Self(Arc::new(std::sync::Mutex::new(Some(Cleanup {
            execution,
            owned,
            ingress,
            durable_continuation,
        }))))
    }

    pub async fn release(&self, identity: &AgentTurnRef, settlement: &AgentRunSettlement) {
        if !confirms_cleanup(settlement) {
            return;
        }
        let taken = self.0.lock().expect("cleanup state lock").take();
        let Some(Cleanup {
            execution,
            mut owned,
            ingress,
            durable_continuation,
        }) = taken
        else {
            return;
        };
        let mut is_primary = None;
        if let Ok(binding) = execution
            .core
            .session_gate
            .active_binding(&identity.session_id)
        {
            is_primary = Some(is_primary_context(&binding.context));
            if let Err(error) = execution
                .finish_settlement(
                    durable_continuation,
                    &binding.context.session,
                    identity,
                    settlement,
                )
                .await
            {
                talos_logging::report_error(&error);
            }
        } else if let Some(store) = &execution.core.execution_store {
            if let Ok(Some(scope)) = store.session_scope(&identity.session_id).await {
                is_primary = Some(scope.session_kind == talos_types::SessionKind::Primary);
                if let Err(error) = execution
                    .finish_settlement(durable_continuation, &scope, identity, settlement)
                    .await
                {
                    talos_logging::report_error(&error);
                }
            }
        }
        let completed_binding = owned
            .as_mut()
            .and_then(|(_, _, reservation)| reservation.execution.take());
        let defer_queue_advance = completed_binding
            .as_deref()
            .map(|binding| is_primary_context(&binding.context))
            .or(is_primary)
            .unwrap_or(false);
        let defer_queue_advance = defer_queue_advance
            || match &execution.core.execution_store {
                Some(store) => store
                    .pending_switch(&identity.session_id)
                    .await
                    .map_or(true, |p| p.is_some_and(|p| p.turn == identity.turn_id)),
                None => false,
            };
        drop(owned);
        drop(ingress);
        if matches!(settlement, AgentRunSettlement::Finished { .. }) && !defer_queue_advance {
            execution.advance_queue(identity.session_id.clone(), completed_binding);
        }
        execution.queue.notify(&identity.session_id);
    }
}

impl Execution {
    pub async fn admit_input(
        &self,
        params: AgentInputParams,
        peer: Option<&str>,
    ) -> Preflight<AgentAdmission> {
        self.core.ensure_active()?;
        if self.core.harnesses.is_none() || self.core.execution_store.is_none() {
            return Err(execution_unavailable());
        }
        if params
            .bound_agent_id
            .as_deref()
            .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(invalid_request());
        }
        let peer = peer.ok_or_else(invalid_request)?;
        super::ExecutionCore::validate_coordinator_id(peer)?;
        self.core.session_gate.authorize_active(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
            &params.identity,
            peer,
        )?;
        let key = ProviderInstanceKey::for_session(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
        );
        if !self.core.session_gate.is_local_turn(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
            &params.identity,
        ) {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Agent Turn is not active on this node",
            ));
        }
        let stopped = self.core.stopped.clone();
        let admission = self.core.harness(&key)?.submit_input(params).await?;
        Ok(Ok(AgentAdmission {
            events: admission.events,
            permit: AgentAdmissionPermit::new(async move {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => Err(execution_unavailable()),
                    result = admission.permit.consume() => result,
                }
            }),
        }))
    }

    pub async fn interrupt_turn(
        &self,
        params: AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<AgentInterruptOutcome> {
        super::ExecutionCore::validate_coordinator_id(peer)?;
        if params
            .bound_agent_id
            .as_deref()
            .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(invalid_request());
        }
        let prepared = self.prepare_interrupt(&params, peer)?;
        self.finish_interrupt(params, peer, prepared).await
    }

    fn prepare_interrupt(
        &self,
        params: &AgentInterruptParams,
        peer: &str,
    ) -> TalosResult<Option<ActiveInterrupt>> {
        self.core.ensure_active()?;
        let key = ProviderInstanceKey::for_session(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
        );
        if self.core.session_gate.is_local_turn(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
            &params.identity,
        ) {
            let cleanup_confirmed = self.core.session_gate.authorize_active(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
                &params.identity,
                peer,
            )?;
            Ok(Some(ActiveInterrupt {
                harness: self.core.harness(&key)?,
                cleanup_confirmed,
            }))
        } else {
            Ok(None)
        }
    }

    async fn finish_interrupt(
        &self,
        params: AgentInterruptParams,
        peer: &str,
        prepared: Option<ActiveInterrupt>,
    ) -> TalosResult<AgentInterruptOutcome> {
        if let Some(prepared) = prepared {
            prepared.harness.interrupt(params).await.map_err(|error| {
                if !prepared.cleanup_confirmed && error.is_code(ErrorCode::ResourceNotFound) {
                    TalosError::from_source(
                        ErrorCode::RunCleanupUnconfirmed,
                        "Agent Turn cleanup is not confirmed by this node instance",
                        error,
                    )
                } else {
                    error
                }
            })
        } else {
            let _ownership = self.core.pin_session(&params.identity.session_id)?;
            let _reservation = self.core.session_gate.reserve_cancel_waiting(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
                &params.identity,
                peer,
                || !self.core.holds_turn(&params.identity),
            )?;
            let key = ProviderInstanceKey::for_session(
                params.provider_kind,
                params.bound_agent_id.as_deref(),
            );
            let identity = params.identity.clone();
            let outcome = self.core.harness(&key)?.interrupt(params).await;
            match &outcome {
                Ok(AgentInterruptOutcome::Cancelled) => {
                    self.core.release_turn(&identity);
                    if let Some(store) = &self.core.execution_store {
                        if let Ok(Some(scope)) = store.session_scope(&identity.session_id).await {
                            if let Ok(Some(state)) = store.execution_state(&scope).await {
                                if state.active_turn.is_none() {
                                    let _ = self.core.session_gate.settled(
                                        &scope,
                                        &identity,
                                        state.history_cursor,
                                    );
                                }
                            }
                        }
                    }
                }
                Ok(AgentInterruptOutcome::CleanupUnconfirmed { .. }) => {
                    let _ = self
                        .core
                        .session_gate
                        .mark_maintenance_cleanup_unconfirmed(&identity.session_id);
                }
                Err(error) if error.is_code(ErrorCode::RunCleanupUnconfirmed) => {
                    let _ = self
                        .core
                        .session_gate
                        .mark_maintenance_cleanup_unconfirmed(&identity.session_id);
                }
                _ => {}
            }
            outcome
        }
    }

    async fn finish_settlement(
        &self,
        durable_continuation: bool,
        session: &AgentSessionContext,
        identity: &AgentTurnRef,
        settlement: &AgentRunSettlement,
    ) -> TalosResult<()> {
        #[cfg(any(test, feature = "test-support"))]
        if let Some(hook) = self
            .core
            .test_faults
            .as_ref()
            .and_then(|faults| faults.before_gate_release.as_ref())
        {
            hook(identity).await;
        }
        self.core.session_gate.cleaned(identity)?;
        let finished = matches!(settlement, AgentRunSettlement::Finished { .. });
        if finished || !durable_continuation {
            match self.core.read_store_execution_state(session).await? {
                Some(state) if state.active_turn.is_none() => {
                    self.core
                        .session_gate
                        .settled(session, identity, state.history_cursor)?;
                }
                None => {
                    self.core
                        .session_gate
                        .settled(session, identity, Default::default())?;
                }
                _ if !finished => return Ok(()),
                _ => {}
            }
        }
        self.core.release_turn(identity);
        Ok(())
    }

    pub(super) async fn finish_disconnected(
        &self,
        harness: &Arc<dyn AgentHarness>,
        session: &AgentSessionContext,
        identity: &AgentTurnRef,
        settlement: impl Future<Output = TalosResult<AgentRunSettlement>>,
    ) {
        let receipt = match interrupt_disconnected(
            harness,
            session.provider_kind,
            session.bound_agent_id.as_deref(),
            identity,
        )
        .await
        {
            Ok(()) => settlement.await,
            Err(error) if error.is_code(ErrorCode::ResourceNotFound) => {
                tokio::select! {
                    biased;
                    receipt = settlement => receipt,
                    () = std::future::ready(()) => Err(error),
                }
            }
            Err(error) => Err(error),
        };
        let cleanup = match receipt {
            Ok(receipt) if confirms_cleanup(&receipt) => {
                self.finish_settlement(
                    harness.capabilities().durable_continuation,
                    session,
                    identity,
                    &receipt,
                )
                .await
            }
            Ok(_) => Err(TalosError::new(
                ErrorCode::RunCleanupUnconfirmed,
                "Disconnected Agent Turn settlement could not confirm cleanup",
            )),
            Err(error) => Err(error),
        };
        if let Err(error) = cleanup {
            talos_logging::report_error(&error);
        }
    }
}
fn confirms_cleanup(settlement: &AgentRunSettlement) -> bool {
    !matches!(
        settlement,
        AgentRunSettlement::Finished { result: Err(error), .. }
            if error.is_code(ErrorCode::RunCleanupUnconfirmed)
    )
}

async fn interrupt_disconnected(
    harness: &Arc<dyn AgentHarness>,
    provider_kind: talos_types::AgentProviderKind,
    bound_agent_id: Option<&str>,
    identity: &AgentTurnRef,
) -> TalosResult<()> {
    match harness
        .interrupt(AgentInterruptParams {
            provider_kind,
            bound_agent_id: bound_agent_id.map(str::to_owned),
            identity: identity.clone(),
        })
        .await
    {
        Err(error) => Err(error),
        Ok(AgentInterruptOutcome::CleanupUnconfirmed { .. }) => Err(TalosError::new(
            ErrorCode::RunCleanupUnconfirmed,
            "Disconnected Agent Turn cleanup could not be confirmed",
        )),
        Ok(_) => Ok(()),
    }
}
