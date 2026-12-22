use super::*;
impl WorkerExecution {
    pub(super) async fn session_title(
        &self,
        lease: Lease,
        mut params: agent_protocol::AgentSessionTitleParams,
    ) -> TalosResult<Option<agent_protocol::AgentSessionTitleResult>> {
        self.session_gate
            .check_owner(&params.session, lease.account())?;
        let request = async {
            match self.harness(&params.session.agent_id) {
                Ok(harness) => harness.generate_session_title(params).await,
                // A late settlement can recover a retained title after Agent deletion.
                Err(error) if error.is_code(ErrorCode::ResourceNotFound) => {
                    let Some(store) = &self.execution_store else {
                        return Err(error);
                    };
                    params.session = store.saved_session(&params.session).await?.ok_or(error)?;
                    store.read_session_title(&params).await
                }
                Err(error) => Err(error),
            }
        };
        tokio::select! { biased; _ = lease.ended() => Err(unauthenticated()), result = request => result }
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

    pub(crate) async fn reserve_binding_update(
        &self,
        session: &agent_protocol::AgentSessionContext,
        peer: &str,
    ) -> TalosResult<impl Send> {
        let cursor = self.durable_state(session).await?.into_idle_cursor()?;
        self.session_gate.binding_update(session, peer, cursor)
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
        let result = match (&operation, self.harness(&session.agent_id)) {
            (SessionMaintenance::Clear, Ok(harness)) => {
                harness.clear_session(session.clone(), expected).await
            }
            (SessionMaintenance::Close, Ok(harness)) => {
                return Ok(harness.close_session(session, expected).await)
            }
            (SessionMaintenance::Retire, Ok(harness)) => {
                harness.retire_session(session.clone(), expected).await
            }
            // Definition deletion shuts down the provider. Its journal, child
            // tree and worktree bindings still belong to this Worker.
            (SessionMaintenance::Retire, Err(error))
                if error.is_code(ErrorCode::ResourceNotFound) =>
            {
                let (Some(store), Some(worktrees)) = (&self.execution_store, &self.worktrees)
                else {
                    return Err(error);
                };
                let _workspace = worktrees.execution_guard().await?;
                let saved = store.saved_session(&session).await?;
                store.retire(saved.as_ref().unwrap_or(&session)).await
            }
            (_, Err(error)) => return Err(error),
        };
        Ok(match result {
            Ok(()) => {
                if matches!(operation, SessionMaintenance::Retire) {
                    self.forget_queue(&session.session_id)?;
                } else if let Some(policy) = self.automation.get() {
                    policy.forget_session_dispatch(&session.session_id);
                }
                self.finish_clear(&session).await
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

    async fn finish_clear(&self, session: &agent_protocol::AgentSessionContext) -> TalosResult<()> {
        if let Some(state) = self.history_state(session.clone()).await? {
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
            let session = match operation {
                SessionMaintenance::Retire => self.management_session(session)?,
                _ => self.session(session)?,
            };
            self.host
                .maintain_session(session, expected, &self.coordinator_id, operation)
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
        let lease = self.host.authorize(&self.auth)?;
        self.host
            .session_gate
            .check_owner(&session, lease.account())?;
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
                .session_subagents(&self.auth, self.management_session(root)?, page)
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

    fn session_send(
        &self,
        mut context: agent_protocol::AgentContext,
        owner: String,
        request: talos_types::SessionSendRequest,
    ) -> agent_protocol::AgentFuture<'_, TalosResult<talos_types::SessionSendResponse>> {
        Box::pin(async move {
            context.session = self.session(context.session)?;
            let bind = self.bind.clone();
            self.host
                .session_send(
                    &self.auth,
                    context,
                    &self.coordinator_id,
                    owner,
                    request,
                    Arc::new(move |auth, session, _| bind(auth, session)),
                )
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
                && !matches!(
                    command,
                    agent_protocol::QueueCommand::RefreshBinding
                        | agent_protocol::QueueCommand::PatchBinding { .. }
                )
            {
                return Err(TalosError::authorization_denied());
            }
            let bind = self.bind.clone();
            #[cfg(any(test, feature = "test-support"))]
            let delivery = self
                .host
                .queue_delivery
                .as_ref()
                .filter(|_| matches!(command, agent_protocol::QueueCommand::Start { .. }));
            #[cfg(any(test, feature = "test-support"))]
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
            #[cfg(any(test, feature = "test-support"))]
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
            if params.session_input.is_some() || params.context.turn_id.is_empty() {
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
            if params.session_input.is_some() || params.agent_id != self.agent_id {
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
            params.session = self.management_session(params.session)?;
            self.host
                .session_title(self.host.authorize(&self.auth)?, params)
                .await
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
