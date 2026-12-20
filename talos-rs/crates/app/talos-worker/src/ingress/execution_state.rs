use super::*;
impl WorkerExecution {
    pub(crate) async fn durable_state_if_available(
        &self,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::SessionExecutionState> {
        if self.harness(&session.agent_id).is_ok() {
            return self.durable_state(session).await;
        }
        let marker = self.session_gate.read(session)?;
        let Some(store) = &self.execution_store else {
            return Ok(marker);
        };
        let Some(mut state) = store.execution_state(session).await? else {
            return Ok(marker);
        };
        state.active_turn = state.active_turn.or(marker.active_turn);
        state.coordinator_id = marker.coordinator_id;
        state.handoff_ready = state.active_turn.is_none() && marker.handoff_ready;
        Ok(state)
    }

    pub(crate) async fn durable_state(
        &self,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::SessionExecutionState> {
        let mut marker = self.session_gate.read(session)?;
        if self.management_agents.is_some() {
            if let Some(state) = self.history_state(session.clone()).await? {
                marker.active_turn = state.active_turn.or(marker.active_turn);
                marker.history_cursor = state.history_cursor;
            }
            return Ok(marker);
        }
        let Some(mut state) = self.history_state(session.clone()).await? else {
            return Ok(marker);
        };
        if let Some(identity) = &state.active_turn {
            if self
                .recover_interrupted_turn(session, &marker, identity)
                .await?
            {
                state = self
                    .history_state(session.clone())
                    .await?
                    .unwrap_or(marker.clone());
            }
        }
        if state.active_turn.is_none()
            && marker.coordinator_id.is_some()
            && (marker.active_turn.is_some() || state.history_cursor != marker.history_cursor)
        {
            // A peer may be between reserving its marker and committing admission.
            // Never infer that it died from the absence of a local invocation.
            match self.session_owner.pin(&session.session_id) {
                Ok(_lease) => {
                    marker = self.session_gate.read(session)?;
                    let Some(current) = self.history_state(session.clone()).await? else {
                        return Ok(marker);
                    };
                    state = current;
                    if state.active_turn.is_none() {
                        self.session_gate.reconcile_idle_journal(
                            session,
                            &marker,
                            &state.history_cursor,
                            &self.session_owner,
                        )?;
                        marker = self.session_gate.read(session)?;
                    }
                }
                Err(error) if error.is_code(ErrorCode::SessionHeld) => {}
                Err(error) => return Err(error),
            }
        }
        state.active_turn = state.active_turn.or(marker.active_turn);
        state.coordinator_id = marker.coordinator_id;
        state.handoff_ready = state.active_turn.is_none() && marker.handoff_ready;
        Ok(state)
    }

    async fn recover_interrupted_turn(
        &self,
        session: &agent_protocol::AgentSessionContext,
        marker: &agent_protocol::SessionExecutionState,
        identity: &talos_types::AgentTurnRef,
    ) -> TalosResult<bool> {
        let Some(store) = &self.execution_store else {
            return Ok(false);
        };
        if marker.active_turn.as_ref() != Some(identity) || self.session_owner.holds_turn(identity)
        {
            return Ok(false);
        }
        let lease = match self.session_owner.pin(&session.session_id) {
            Ok(lease) => lease,
            Err(error) if error.is_code(ErrorCode::SessionHeld) => return Ok(false),
            Err(error) => return Err(error),
        };
        let Some(reservation) =
            self.session_gate
                .reserve_orphan(session, marker, identity, &self.session_owner)?
        else {
            return Ok(false);
        };
        // Keep both guards until even a cancelled reader's journal write has completed.
        let (store, context, identity) = (store.clone(), session.clone(), identity.clone());
        let generation = marker.history_cursor.history_generation;
        tokio::spawn(async move {
            let _guards = (lease, reservation);
            store
                .recover_interrupted_turn(&context, &identity, generation)
                .await
        })
        .await
        .map_err(|err| TalosError::internal_with_source("Recover interrupted Worker Turn.", err))?
    }

    // The execution marker survives restarts. Preserve its trusted peer so
    // a client can still enqueue or interrupt during an autonomous delivery.
    pub(crate) fn delivery_coordinator(
        &self,
        auth: &NodeAuth,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<Option<String>> {
        if let Ok(binding) = self.session_gate.active_binding(&session.session_id) {
            self.check_session_binding(auth, session, &binding)?;
            return Ok(Some(binding.peer.clone()));
        }
        Ok(self.session_gate.read(session)?.coordinator_id)
    }

    pub(crate) async fn reserve_binding_update(
        &self,
        session: &agent_protocol::AgentSessionContext,
        peer: &str,
    ) -> TalosResult<(impl Send, talos_types::SessionHistoryCursor)> {
        let cursor = self.durable_state(session).await?.into_idle_cursor()?;
        let reservation = self.session_gate.maintenance(session, peer, &cursor)?;
        Ok((reservation, cursor))
    }

    pub(super) async fn maintain_session(
        &self,
        session: agent_protocol::AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
        peer: &str,
        operation: SessionMaintenance,
    ) -> Preflight<()> {
        // Reclaim a cleared journal under the same ownership and reservation
        // as the original clear, even if the previous response was lost.
        let _owner = self.session_owner.pin(&session.session_id)?;
        let cursor = self.durable_state(&session).await?.into_idle_cursor()?;
        let retry = matches!(operation, SessionMaintenance::Clear)
            && cursor.is_cleared_successor_of(expected.history_generation);
        if !retry {
            cursor.ensure_matches(&expected)?;
        }
        let clear_guard = if matches!(operation, SessionMaintenance::Clear) {
            Some(self.automation_mutations.write().await)
        } else {
            None
        };
        let _reservation = self.session_gate.maintenance(&session, peer, &cursor)?;
        if clear_guard.is_some() {
            if let Some(policy) = self.automation.get() {
                if let Some((_, context, _, _)) = policy.store.binding(&session.session_id).await? {
                    policy.settle_pending(&context).await?;
                }
            }
        }
        let harness = self.harness(&session.agent_id)?;
        let result = match operation {
            SessionMaintenance::Clear => harness.clear_session(session.clone(), expected).await,
            SessionMaintenance::Retire => harness.retire_session(session.clone(), expected).await,
            SessionMaintenance::Close => return Ok(harness.close_session(session, expected).await),
        };
        Ok(match result {
            Ok(()) => {
                if matches!(operation, SessionMaintenance::Retire) {
                    self.forget_queue(&session.session_id)?;
                } else if let Some(policy) = self.automation.get() {
                    policy.forget_session_dispatch(&session.session_id);
                }
                self.finish_clear(&session, &harness).await
            }
            Err(error) => Err(error),
        })
    }

    pub(super) fn reserve_reflection(
        &self,
        session: &agent_protocol::AgentSessionContext,
        peer: &str,
    ) -> TalosResult<(talos_run_control::SessionLease, session_gate::Reservation)> {
        let owner = self.session_owner.pin(&session.session_id)?;
        let reservation = self.session_gate.reflection(session, peer)?;
        Ok((owner, reservation))
    }

    pub(super) async fn fork_session_history(
        &self,
        params: agent_protocol::AgentSessionForkParams,
        peer: &str,
    ) -> TalosResult<i64> {
        let harness = self.harness(&params.source.agent_id)?;
        let _source = harness
            .capabilities()
            .is_some_and(|capabilities| capabilities.native_sessions)
            .then(|| self.session_owner.pin(&params.source.session_id))
            .transpose()?;
        let _owner = self.session_owner.pin(&params.target.session_id)?;
        let _reservation = self.session_gate.fork_target(&params.target, peer)?;
        harness.fork_session_history(params).await
    }

    async fn finish_clear(
        &self,
        session: &agent_protocol::AgentSessionContext,
        harness: &Arc<dyn AgentHarness>,
    ) -> TalosResult<()> {
        if let Some(state) = harness
            .read_session_execution_state(session.clone())
            .await?
        {
            self.session_gate
                .reset_cursor(session, state.history_cursor)?;
        }
        Ok(())
    }
}

// Library projection of the same Worker boundary, not a second Harness owner.
pub(super) struct LocalAgentHarness {
    pub(super) host: WorkerExecution,
    pub(super) bind: LocalResourceBinder,
    pub(super) agent_id: String,
    pub(super) auth: NodeAuth,
    pub(super) coordinator_id: String,
}
impl LocalAgentHarness {
    fn maintain_session(
        &self,
        session: agent_protocol::AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
        operation: SessionMaintenance,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            self.host
                .maintain_session(
                    self.session(session)?,
                    expected,
                    &self.coordinator_id,
                    operation,
                )
                .await?
        })
    }

    fn session(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        self.host.harness(&self.agent_id)?;
        self.management_session(session)
    }

    fn management_session(
        &self,
        mut session: agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        self.host.authorize(&self.auth)?;
        if session.agent_id != self.agent_id || session.session_id.is_empty() {
            return Err(invalid_request());
        }
        // Resolve paths at the owning Worker, exactly as the external adapter does.
        session.workspace = self
            .host
            .config
            .read()
            .expect("Worker config lock")
            .resolve_workspace(&session.workspace.workspace_id, &session.workspace.user_id)?;
        Ok(session)
    }
}
impl AgentHarness for LocalAgentHarness {
    fn import_subagents(
        &self,
        root: agent_protocol::AgentSessionContext,
        children: Vec<agent_protocol::ChildSession>,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            self.host
                .import_subagents(
                    &self.auth,
                    self.session(root)?,
                    children,
                    /*register*/ false,
                )
                .await
        })
    }
    fn session_subagents(
        &self,
        root: agent_protocol::AgentSessionContext,
        page: talos_types::SessionSubagentsRequest,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<agent_protocol::ChildPage>> {
        Box::pin(async move {
            self.host
                .session_subagents(&self.auth, self.session(root)?, page)
                .await
        })
    }
    fn automation(
        &self,
        mut context: agent_protocol::AgentContext,
        command: agent_protocol::WorkerAutomationCommand,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<agent_protocol::WorkerAutomationReply>> {
        Box::pin(async move {
            context.session = self.management_session(context.session)?;
            let bind = self.bind.clone();
            self.host
                .automation(
                    &self.auth,
                    context,
                    &self.coordinator_id,
                    Arc::new(move |auth, session, _| bind(auth, session)),
                    command,
                )
                .await
        })
    }

    fn session_delivery(
        &self,
        scope: agent_protocol::DeliveryScope,
        owner: String,
        command: agent_protocol::DeliveryCommand,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<agent_protocol::DeliveryReply>> {
        use agent_protocol::DeliveryScope;
        Box::pin(async move {
            let scope = match scope {
                DeliveryScope::Saved(session)
                    if matches!(command, agent_protocol::DeliveryCommand::InvalidatePolicy) =>
                {
                    DeliveryScope::Saved(Box::new(self.management_session(*session)?))
                }
                DeliveryScope::Saved(session) => {
                    DeliveryScope::Saved(Box::new(self.session(*session)?))
                }
                DeliveryScope::Prepared(mut context) => {
                    context.session = self.session(context.session)?;
                    DeliveryScope::Prepared(context)
                }
            };
            self.host
                .session_delivery(&self.auth, scope, &self.coordinator_id, &owner, command)
                .await
        })
    }

    fn message_queue(
        &self,
        mut context: agent_protocol::AgentContext,
        command: agent_protocol::QueueCommand,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<agent_protocol::QueueReply>> {
        Box::pin(async move {
            context.session = self.management_session(context.session)?;
            if self.host.management_agents.is_some()
                && !matches!(command, agent_protocol::QueueCommand::RefreshBinding)
            {
                return Err(TalosError::authorization_denied());
            }
            let bind = self.bind.clone();
            #[cfg(feature = "test-support")]
            let delivery = self
                .host
                .queue_delivery
                .as_ref()
                .filter(|_| matches!(command, agent_protocol::QueueCommand::Start { .. }));
            #[cfg(feature = "test-support")]
            if let Some(check) = delivery {
                check(/*committed*/ false)?;
            }
            let reply = self
                .host
                .message_queue(
                    &self.auth,
                    context,
                    &self.coordinator_id,
                    command,
                    Arc::new(move |auth, session, _| bind(auth, session)),
                )
                .await?;
            #[cfg(feature = "test-support")]
            if let Some(check) = delivery {
                check(/*committed*/ true)?;
            }
            Ok(reply)
        })
    }

    fn fork_session_history(
        &self,
        mut params: agent_protocol::AgentSessionForkParams,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<i64>> {
        Box::pin(async move {
            params.source = self.session(params.source)?;
            params.target = self.session(params.target)?;
            self.host
                .fork_session_history(params, &self.coordinator_id)
                .await
        })
    }

    fn read_execution_payload(
        &self,
        mut params: agent_protocol::AgentExecutionPayloadParams,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<agent_protocol::AgentExecutionPayloadResult>>
    {
        Box::pin(async move {
            params.session = self.session(params.session)?;
            self.host
                .harness(&self.agent_id)?
                .read_execution_payload(params)
                .await
        })
    }
    fn read_session_events(
        &self,
        mut params: agent_protocol::AgentSessionEventsParams,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<agent_protocol::AgentSessionEventsResult>>
    {
        Box::pin(async move {
            params.session = self.session(params.session)?;
            self.host
                .harness(&self.agent_id)?
                .read_session_events(params)
                .await
        })
    }

    fn read_session_execution_state(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<Option<agent_protocol::SessionExecutionState>>>
    {
        Box::pin(async move {
            Ok(Some(
                self.host.durable_state(&self.session(session)?).await?,
            ))
        })
    }

    fn start(
        &self,
        mut params: agent_protocol::AgentRunParams,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<AgentRunExecution>> {
        Box::pin(async move {
            params.validate()?;
            if params.context.turn_id.is_empty() {
                return Err(invalid_request());
            }
            params.context.session = self.session(params.context.session)?;
            self.host
                .admit_start(
                    &self.auth,
                    params,
                    &self.coordinator_id,
                    None,
                    |auth, session| (self.bind)(auth, session),
                )
                .await?
        })
    }
    fn compact_session(
        &self,
        mut context: agent_protocol::AgentContext,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<AgentRunExecution>> {
        Box::pin(async move {
            if context.turn_id.is_empty() {
                return Err(invalid_request());
            }
            context.session = self.session(context.session)?;
            self.host
                .admit_compact(
                    &self.auth,
                    context,
                    &self.coordinator_id,
                    |auth, session| (self.bind)(auth, session),
                )
                .await?
        })
    }
    fn submit_input(
        &self,
        params: agent_protocol::AgentInputParams,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<agent_protocol::AgentAdmission>> {
        Box::pin(async move {
            if params.agent_id != self.agent_id {
                return Err(invalid_request());
            }
            let lease = self.host.authorize(&self.auth)?;
            let admission = self
                .host
                .admit_input(&self.auth, params, Some(&self.coordinator_id))
                .await??;
            Ok(agent_protocol::AgentAdmission {
                events: admission.events,
                permit: agent_protocol::AgentAdmissionPermit::new(async move {
                    tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = admission.permit.consume() => result }
                }),
            })
        })
    }
    fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<talos_agent_api::AgentInterruptOutcome>> {
        Box::pin(async move {
            if params.agent_id != self.agent_id {
                return Err(invalid_request());
            }
            self.host
                .interrupt_typed(&self.auth, params, &self.coordinator_id)
                .await
        })
    }
    fn clear_session(
        &self,
        session: agent_protocol::AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<()>> {
        self.maintain_session(session, expected, SessionMaintenance::Clear)
    }
    fn retire_session(
        &self,
        session: agent_protocol::AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<()>> {
        self.maintain_session(session, expected, SessionMaintenance::Retire)
    }
    fn close_session(
        &self,
        session: agent_protocol::AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<()>> {
        self.maintain_session(session, expected, SessionMaintenance::Close)
    }
    fn read_workspace_memory(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<talos_memory::UserWorkspaceMemorySnapshot>>
    {
        Box::pin(async move {
            let session = self.session(session)?;
            self.host
                .harness(&self.agent_id)?
                .read_workspace_memory(session)
                .await
        })
    }
    fn update_workspace_memory(
        &self,
        session: agent_protocol::AgentSessionContext,
        update: talos_memory::UserWorkspaceMemoryUpdate,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<talos_memory::UserWorkspaceMemorySnapshot>>
    {
        Box::pin(async move {
            let session = self.session(session)?;
            self.host
                .harness(&self.agent_id)?
                .update_workspace_memory(session, update)
                .await
        })
    }
    fn generate_session_title(
        &self,
        mut params: agent_protocol::AgentSessionTitleParams,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<Option<agent_protocol::AgentSessionTitleResult>>>
    {
        Box::pin(async move {
            let session = self.session(params.session)?;
            params.session = session;
            let lease = self.host.authorize(&self.auth)?;
            let harness = self.host.harness(&self.agent_id)?;
            tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = harness.generate_session_title(params) => result }
        })
    }

    fn form_dream_memory(
        &self,
        mut params: agent_protocol::DreamMemoryParams,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<agent_protocol::DreamMemoryResult>> {
        Box::pin(async move {
            let session = self.session(params.session)?;
            params.session = session.clone();
            let lease = self.host.authorize(&self.auth)?;
            let _reflection = self
                .host
                .reserve_reflection(&session, &self.coordinator_id)?;
            let _resources = (self.bind)(&self.auth, &session).await?;
            let harness = self.host.harness(&self.agent_id)?;
            tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = harness.form_dream_memory(params) => result }
        })
    }
    fn shutdown(&self, timeout: Duration) -> agent_protocol::AgentFuture<'_, TalosResult<()>> {
        Box::pin(async move {
            self.host.authorize(&self.auth)?;
            let harness = self.host.harness(&self.agent_id)?;
            self.host
                .shutdown_harness(&self.agent_id, harness, timeout)
                .await
        })
    }
}
