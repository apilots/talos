use super::*;
struct OwnedRun {
    ownership: talos_run_control::SessionLease,
}

struct PreparedRun {
    harness: Arc<dyn AgentHarness>,
    session: agent_protocol::AgentSessionContext,
    identity: talos_types::AgentCaller,
    ownership: talos_run_control::SessionLease,
    reservation: session_gate::Reservation,
}

impl ExecutionEngine {
    pub(super) async fn finish_disconnected(
        &self,
        harness: &Arc<dyn AgentHarness>,
        session: &agent_protocol::AgentSessionContext,
        identity: &talos_agent_api::AgentTurnRef,
        settlement: impl Future<Output = TalosResult<agent_protocol::AgentRunSettlement>>,
    ) {
        let receipt = match interrupt_disconnected(
            harness,
            session.provider_kind,
            session.bound_agent_id.as_deref(),
            identity,
        )
        .await
        {
            // Provider effects can stop before the recorder commits the settlement.
            Ok(()) => settlement.await,
            Err(error) if error.is_code(ErrorCode::ResourceNotFound) => {
                // Harness sends the receipt before removing its live invocation.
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
                self.finish_settlement(harness.as_ref(), session, identity, &receipt)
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
            self.cleanup_failure
                .lock()
                .expect("Agent cleanup lock poisoned")
                .get_or_insert(error);
        }
    }

    async fn finish_settlement(
        &self,
        harness: &dyn AgentHarness,
        session: &agent_protocol::AgentSessionContext,
        identity: &talos_agent_api::AgentTurnRef,
        settlement: &agent_protocol::AgentRunSettlement,
    ) -> TalosResult<()> {
        #[cfg(test)]
        if let Some(hook) = &self.before_gate_release {
            hook(identity).await;
        }
        if let Some(policy) = self.automation.get() {
            if let Ok(binding) = self.session_gate.active_binding(&identity.session_id) {
                if let Err(error) = policy.settle_pending(binding.context()).await {
                    talos_logging::report_error(&error);
                }
            }
        }
        self.session_gate.cleaned(identity)?;
        let finished = matches!(
            settlement,
            agent_protocol::AgentRunSettlement::Finished { .. }
        );
        if finished
            || !harness
                .capabilities()
                .is_some_and(|caps| caps.durable_continuation)
        {
            // An interrupt may have already closed an undelivered waiting receipt.
            // Otherwise the live approval must remain with this process.
            match harness
                .read_session_execution_state(session.clone())
                .await?
            {
                Some(state) if state.active_turn.is_none() => {
                    self.session_gate
                        .settled(session, identity, state.history_cursor)?;
                }
                _ if !finished => return Ok(()),
                _ => {}
            }
        }
        self.session_owner.release_turn(identity);
        Ok(())
    }

    // Both the library handle and RPC projection use this same admission and
    // settlement owner. Events are forwarded only into a single rendezvous
    // slot so the RPC projection's 32-frame queue remains the backpressure
    // limit, while this owner can still drop the original receiver.
    pub(super) fn guard_run(
        &self,
        harness: Arc<dyn AgentHarness>,
        execution: AgentRunExecution,
        session: agent_protocol::AgentSessionContext,
        caller: talos_types::AgentCaller,
        resources: (
            talos_run_control::SessionLease,
            Box<dyn Send>,
            session_gate::Reservation,
        ),
    ) -> AgentRunExecution {
        use agent_protocol::{
            AgentAdmission, AgentAdmissionPermit, AgentProgressEventReceiver,
            AgentRunSettlementReceiver,
        };
        use tokio::sync::oneshot;
        let identity = caller.turn_ref();
        let key = talos_agent::ProviderInstanceKey::for_session(
            caller.provider_kind,
            caller.bound_agent_id.as_deref(),
        );
        let (events_tx, events_rx) = mpsc::channel(1);
        let (settlement_tx, settlement_rx) = oneshot::channel();
        let (commit_tx, commit_rx) = oneshot::channel();
        let (accepted_tx, accepted_rx) = oneshot::channel();
        let host = self.clone();
        let AgentRunExecution {
            admission,
            mut events,
            settlement,
        } = execution;
        tokio::spawn(async move {
            let (ownership, _resource_guard, mut reservation) = resources;
            tokio::select! {
                biased;
                _ = host.stopped.cancelled() => return,
                _ = events_tx.closed() => return,
                committed = commit_rx => if committed.is_err() { return; },
            }
            let admitted = (|| {
                host.ensure_active()?;
                reservation.consuming(&identity)?;
                ownership.retain_turn(&identity.turn_id);
                host.active
                    .lock()
                    .expect("Agent active lock poisoned")
                    .insert((
                        key.clone(),
                        identity.session_id.clone(),
                        identity.turn_id.clone(),
                    ));
                Ok(())
            })();
            if let Err(error) = admitted {
                let _ = accepted_tx.send(Err(error));
                return;
            }
            let consumed = tokio::select! {
                biased;
                _ = host.stopped.cancelled() => None,
                result = admission.permit.consume() => Some(result),
            };
            match consumed {
                Some(Ok(())) => {
                    if let Some(policy) = host.automation.get() {
                        if let Ok(Some(origin)) = policy.store.origin(&identity).await {
                            policy.forget_explicit_dispatch(
                                &identity.session_id,
                                &crate::agent::automation::automation_object(&origin),
                            );
                        }
                    }
                    let _ = accepted_tx.send(Ok(()));
                }
                Some(Err(error)) => {
                    if error.is_code(ErrorCode::RunCleanupUnconfirmed) {
                        host.cleanup_failure
                            .lock()
                            .expect("Agent cleanup lock poisoned")
                            .get_or_insert(error.clone());
                    }
                    match harness.read_session_execution_state(session.clone()).await {
                        // An Agent child rejected at its first budget check has no
                        // journal row. Restore the reservation without inventing a cursor.
                        Ok(None) if error.is_code(ErrorCode::SessionBudgetExceeded) => {
                            reservation.rollback();
                            host.session_owner.release_turn(&identity);
                        }
                        Ok(Some(state))
                            if state.active_turn.is_none()
                                && state.history_cursor.completed_turn_id.as_deref()
                                    != Some(identity.turn_id.as_str()) =>
                        {
                            drop(reservation);
                            host.session_owner.release_turn(&identity);
                            if let Err(cleanup) = host.session_gate.reconcile_unadmitted(
                                &session,
                                &identity,
                                state.history_cursor,
                            ) {
                                talos_logging::report_error(&cleanup);
                            }
                        }
                        _ => {}
                    }
                    let _ = accepted_tx.send(Err(error));
                    host.active
                        .lock()
                        .expect("Agent active lock poisoned")
                        .remove(&(key, identity.session_id, identity.turn_id));
                    return;
                }
                None => {
                    drop(events);
                    host.finish_disconnected(&harness, &session, &identity, settlement.recv())
                        .await;
                    host.active
                        .lock()
                        .expect("Agent active lock poisoned")
                        .remove(&(key, identity.session_id, identity.turn_id));
                    return;
                }
            }
            let mut settlement = Box::pin(settlement.recv());
            let mut events_open = true;
            let mut delivery_open = true;
            loop {
                tokio::select! {
                    biased;
                    _ = host.stopped.cancelled() => break,
                    event = events.recv(), if events_open => match event {
                        Some(event) => {
                            host.notify_queue(&session.session_id);
                            if delivery_open {
                                tokio::select! {
                                    biased;
                                    _ = host.stopped.cancelled() => break,
                                    sent = events_tx.send(event) => delivery_open = sent.is_ok(),
                                }
                            }
                        }
                        None => events_open = false,
                    },
                    result = &mut settlement, if !events_open => {
                        let result = match result {
                            Ok(settlement) if confirms_cleanup(&settlement) => {
                                host.finish_settlement(harness.as_ref(), &session, &identity, &settlement).await.map(|()| settlement)
                            }
                            result => result,
                        };
                        host.active.lock().expect("Agent active lock poisoned").remove(&(key, identity.session_id, identity.turn_id));
                        let completed_binding = reservation.execution.take();
                        drop(reservation);
                        if matches!(&result, Ok(agent_protocol::AgentRunSettlement::Finished { .. })) {
                            host.advance_queue(session.session_id.clone(), completed_binding);
                        }
                        host.notify_queue(&session.session_id);
                        if let Err(Err(error) | Ok(agent_protocol::AgentRunSettlement::Finished { result:Err(error),.. })) = settlement_tx.send(result) {
                            talos_logging::report_error(&error);
                        }
                        return;
                    }
                }
            }
            drop(events);
            host.finish_disconnected(&harness, &session, &identity, settlement.as_mut())
                .await;
            host.active
                .lock()
                .expect("Agent active lock poisoned")
                .remove(&(key, identity.session_id, identity.turn_id));
        });
        AgentRunExecution {
            admission: AgentAdmission {
                events: admission.events,
                permit: AgentAdmissionPermit::new(async move {
                    commit_tx.send(()).map_err(|_| service_unavailable())?;
                    accepted_rx.await.map_err(|_| service_unavailable())?
                }),
            },
            events: AgentProgressEventReceiver::new(events_rx),
            settlement: AgentRunSettlementReceiver::new(settlement_rx),
        }
    }

    fn own_run(&self, context: &agent_protocol::AgentContext) -> TalosResult<OwnedRun> {
        self.ensure_active()?;
        let ownership = self.session_owner.pin(&context.session.session_id)?;
        Ok(OwnedRun { ownership })
    }

    async fn prepare_run(
        &self,
        owned: OwnedRun,
        context: &agent_protocol::AgentContext,
        admission: session_gate::RunAdmission,
        coordinator: &str,
    ) -> TalosResult<PreparedRun> {
        let OwnedRun { ownership } = owned;
        let identity = context.identity();
        let key = session_instance_key(&context.session);
        let harness = self.harness(&key)?;
        if matches!(admission, session_gate::RunAdmission::Continuation) {
            self.session_gate.confirm_orphan_cleanup(
                context.session.provider_kind,
                context.session.bound_agent_id.as_deref(),
                &identity,
                coordinator,
                || !self.session_owner.holds_turn(&identity),
            )?;
        }
        let expected = self.durable_state(&context.session).await?.history_cursor;
        let reservation = self.session_gate.reserve(
            &context.session,
            &identity,
            coordinator,
            &expected,
            admission,
        )?;
        self.ensure_active()?;
        Ok(PreparedRun {
            harness,
            session: context.session.clone(),
            identity: talos_types::AgentCaller {
                provider_kind: context.session.provider_kind,
                bound_agent_id: context.session.bound_agent_id.clone(),
                session_id: identity.session_id,
                turn_id: identity.turn_id,
            },
            ownership,
            reservation,
        })
    }

    async fn finish_admission(
        &self,
        prepared: PreparedRun,
        execution: TalosResult<AgentRunExecution>,
        bind: impl FnOnce(&agent_protocol::AgentSessionContext) -> ResourceGuardFuture,
    ) -> Preflight<AgentRunExecution> {
        let execution = match execution {
            Ok(execution) => execution,
            Err(error) => return Ok(Err(error)),
        };
        let resource_guard = bind(&prepared.session).await?;
        Ok(Ok(self.guard_run(
            prepared.harness,
            execution,
            prepared.session,
            prepared.identity,
            (prepared.ownership, resource_guard, prepared.reservation),
        )))
    }

    async fn replay_admitted(
        &self,
        _owned: &OwnedRun,
        params: &agent_protocol::AgentRunParams,
        coordinator: &str,
    ) -> TalosResult<Option<AgentRunExecution>> {
        let marker = self.session_gate.read(&params.context.session)?;
        // Replaying a finished command must never reserve its old Turn again.
        // A newer terminal cursor cannot settle that stale reservation.
        if marker.active_turn.is_none() && marker.history_cursor.completed_turn_id.is_some() {
            return self
                .harness(&session_instance_key(&params.context.session))?
                .replay_admitted_run(params.clone())
                .await;
        }
        if marker.active_turn.as_ref() != Some(&params.context.identity())
            || marker.coordinator_id.as_deref() != Some(coordinator)
        {
            return Ok(None);
        }
        let harness = self.harness(&session_instance_key(&params.context.session))?;
        let state = harness
            .read_session_execution_state(params.context.session.clone())
            .await?;
        if !state
            .is_some_and(|state| state.active_turn.as_ref() == Some(&params.context.identity()))
        {
            return Ok(None);
        }
        // Query the journal without admitting work: a new continuation shares
        // the Turn identity but must reacquire the original protected resources.
        harness.replay_admitted_run(params.clone()).await
    }

    pub(crate) async fn admit_start(
        &self,
        mut params: agent_protocol::AgentRunParams,
        coordinator: &str,
        binding: Option<&Arc<BoundSession>>,
        bind: impl FnOnce(&agent_protocol::AgentSessionContext) -> ResourceGuardFuture,
    ) -> Preflight<AgentRunExecution> {
        let owned = self.own_run(&params.context)?;
        if let Some(binding) = binding {
            if binding.owner.is_some() {
                return Err(TalosError::authorization_denied());
            }
            self.session_gate.ensure_current(binding)?;
        }
        if params.automation_origin.is_some() && binding.is_none() {
            return Err(TalosError::authorization_denied());
        }
        let activation = self.prepare_automation_input(&mut params).await?;
        if let Some(execution) = self.replay_admitted(&owned, &params, coordinator).await? {
            return Ok(Ok(execution));
        }
        let admission = if params.intent == agent_protocol::AgentRunIntent::RespondUserAction {
            session_gate::RunAdmission::Continuation
        } else {
            session_gate::RunAdmission::NewTurn
        };
        let mut prepared = self
            .prepare_run(owned, &params.context, admission, coordinator)
            .await?;
        if let agent_protocol::AgentRunIntent::Retry {
            retry_of_message_id,
        } = &params.intent
        {
            self.validate_retry_attempt(&params.context.session.session_id, retry_of_message_id)
                .await?;
        }
        // Configuration may have changed while we waited for the journal.
        prepared.reservation.execution = Some(match binding {
            Some(binding) => {
                self.session_gate.ensure_current(binding)?;
                binding.clone()
            }
            None => self.bind_resolved_session(params.context.clone(), coordinator)?,
        });
        let id = &params.context.session.session_id;
        let _policy_guard = if activation.is_some() || params.automation_origin.is_some() {
            let policy = self.automation_service()?;
            let guard = policy.lock(id).await;
            if let Some(mode) = activation {
                let own = binding.map(|_| params.input.message_id.as_str());
                policy.validate_mode(id, mode, None, own).await?;
                policy.select(id);
            }
            Some(guard)
        } else {
            None
        };
        if let Some(origin) = params.automation_origin.as_ref() {
            let object = crate::agent::automation::automation_object(origin);
            if !self
                .automation_service()?
                .can_dispatch_automation(id, &object)
                .await?
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Automation awaits an explicit request after cancellation.",
                ));
            }
            // Recheck after asynchronous Skill resolution under the same owner gate
            // used by User enqueue. An unadmitted automatic turn never jumps User work.
            let waiting = self
                .message_queue
                .list(&params.context.session.session_id)?
                .messages;
            let human_waiting = waiting
                .iter()
                .any(|message| message.source == talos_types::QueuedMessageSource::User);
            if human_waiting
                || (matches!(origin, talos_types::AutomationTurnOrigin::Goal { .. })
                    && !waiting.is_empty())
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "Automatic work must wait for queued User messages.",
                ));
            }
        }
        if params.automation_origin.is_none()
            && params.intent != agent_protocol::AgentRunIntent::RespondUserAction
        {
            if let Some(current) = &prepared.reservation.execution {
                self.refresh_automation_context(current, /*idle_refresh*/ false)
                    .await?;
            }
        }
        let execution = prepared.harness.start(params).await;
        self.finish_admission(prepared, execution, bind).await
    }

    pub(super) async fn admit_compact(
        &self,
        context: agent_protocol::AgentContext,
        coordinator: &str,
        bind: impl FnOnce(&agent_protocol::AgentSessionContext) -> ResourceGuardFuture,
    ) -> Preflight<AgentRunExecution> {
        let prepared = self
            .prepare_run(
                self.own_run(&context)?,
                &context,
                session_gate::RunAdmission::NewTurn,
                coordinator,
            )
            .await?;
        let execution = prepared.harness.compact_session(context).await;
        self.finish_admission(prepared, execution, bind).await
    }

    pub(crate) async fn admit_input(
        &self,
        params: agent_protocol::AgentInputParams,
        peer: Option<&str>,
    ) -> Preflight<agent_protocol::AgentAdmission> {
        self.ensure_active()?;
        let peer = peer.ok_or_else(invalid_request)?;
        self.session_gate.authorize_active(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
            &params.identity,
            peer,
        )?;
        let key = talos_agent::ProviderInstanceKey::for_session(
            params.provider_kind,
            params.bound_agent_id.as_deref(),
        );
        if !self
            .active
            .lock()
            .expect("Agent active lock poisoned")
            .contains(&(
                key.clone(),
                params.identity.session_id.clone(),
                params.identity.turn_id.clone(),
            ))
        {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Agent Turn is not active on this node",
            ));
        }
        Ok(self.harness(&key)?.submit_input(params).await)
    }
}
fn confirms_cleanup(settlement: &agent_protocol::AgentRunSettlement) -> bool {
    !matches!(
        settlement,
        agent_protocol::AgentRunSettlement::Finished { result: Err(error), .. }
            if error.is_code(ErrorCode::RunCleanupUnconfirmed)
    )
}
