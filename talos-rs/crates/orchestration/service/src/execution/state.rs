use super::*;
impl ExecutionEngine {
    pub(super) async fn session_title(
        &self,
        mut params: agent_protocol::AgentSessionTitleParams,
    ) -> TalosResult<Option<agent_protocol::AgentSessionTitleResult>> {
        self.ensure_active()?;
        self.session_gate.check_owner(&params.session, None)?;
        let request = async {
            match self.harness(&session_instance_key(&params.session)) {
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
        tokio::select! { biased; _ = self.stopped.cancelled() => Err(service_unavailable()), result = request => result }
    }

    pub(crate) async fn durable_state(
        &self,
        session: &agent_protocol::AgentSessionContext,
    ) -> TalosResult<agent_protocol::SessionExecutionState> {
        let mut marker = self.session_gate.read(session)?;
        if self.management_targets.is_some() {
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
        .map_err(|err| {
            TalosError::internal_with_source("Recover interrupted execution Turn.", err)
        })?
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
        let result = match (&operation, self.harness(&session_instance_key(&session))) {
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
            // tree and worktree bindings still belong to this execution runtime.
            (SessionMaintenance::Retire, Err(error))
                if error.is_code(ErrorCode::ResourceNotFound) =>
            {
                let (Some(store), Some(worktrees)) = (&self.execution_store, &self.worktrees)
                else {
                    return Err(error);
                };
                if !store.is_retired(&session.session_id).await? {
                    cursor.ensure_matches(&expected)?;
                }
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
        let harness = self.harness(&session_instance_key(&params.source))?;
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
    pub(crate) fn validate_local_session(
        &self,
        mut session: agent_protocol::AgentSessionContext,
        require_live_harness: bool,
    ) -> TalosResult<agent_protocol::AgentSessionContext> {
        self.ensure_active()?;
        if session.session_id.is_empty()
            || session
                .bound_agent_id
                .as_deref()
                .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(invalid_request());
        }
        let key = session_instance_key(&session);
        if require_live_harness {
            self.harness(&key)?;
        } else if self.management_targets.is_some() || self.execution_store.is_none() {
            self.check_management_target(&key)?;
        }
        self.session_gate.check_owner(&session, None)?;
        // Resolve paths at the owning execution runtime.
        session.workspace = self.resolve_session_workspace(&session)?;
        Ok(session)
    }

    fn validate_coordinator_id(coordinator_id: &str) -> TalosResult<()> {
        if uuid::Uuid::parse_str(coordinator_id).is_err() {
            return Err(invalid_request());
        }
        Ok(())
    }

    pub async fn start_turn(
        &self,
        mut params: agent_protocol::AgentRunParams,
        coordinator_id: &str,
        bind: &LocalResourceBinder,
    ) -> TalosResult<AgentRunExecution> {
        Self::validate_coordinator_id(coordinator_id)?;
        params.validate()?;
        if params.session_input.is_some() || params.context.turn_id.is_empty() {
            return Err(invalid_request());
        }
        params.context.session = self.validate_local_session(params.context.session, true)?;
        self.admit_start(params, coordinator_id, None, |session| bind(session))
            .await?
    }

    pub async fn compact_session_turn(
        &self,
        mut context: agent_protocol::AgentContext,
        coordinator_id: &str,
        bind: &LocalResourceBinder,
    ) -> TalosResult<AgentRunExecution> {
        Self::validate_coordinator_id(coordinator_id)?;
        if context.turn_id.is_empty() {
            return Err(invalid_request());
        }
        context.session = self.validate_local_session(context.session, true)?;
        self.admit_compact(context, coordinator_id, |session| bind(session))
            .await?
    }

    pub async fn submit_turn_input(
        &self,
        params: agent_protocol::AgentInputParams,
        coordinator_id: &str,
    ) -> TalosResult<agent_protocol::AgentAdmission> {
        Self::validate_coordinator_id(coordinator_id)?;
        if params.session_input.is_some()
            || params
                .bound_agent_id
                .as_deref()
                .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(invalid_request());
        }
        let stopped = self.stopped.clone();
        let admission = self.admit_input(params, Some(coordinator_id)).await??;
        Ok(agent_protocol::AgentAdmission {
            events: admission.events,
            permit: agent_protocol::AgentAdmissionPermit::new(async move {
                tokio::select! {
                    biased;
                    _ = stopped.cancelled() => Err(service_unavailable()),
                    result = admission.permit.consume() => result,
                }
            }),
        })
    }

    pub async fn interrupt_turn(
        &self,
        params: AgentInterruptParams,
        coordinator_id: &str,
    ) -> TalosResult<talos_agent_api::AgentInterruptOutcome> {
        Self::validate_coordinator_id(coordinator_id)?;
        if params
            .bound_agent_id
            .as_deref()
            .is_some_and(|agent_id| agent_id.trim().is_empty())
        {
            return Err(invalid_request());
        }
        self.interrupt_typed(params, coordinator_id).await
    }

    pub async fn clear_session_history(
        &self,
        session: agent_protocol::AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
        coordinator_id: &str,
    ) -> TalosResult<()> {
        Self::validate_coordinator_id(coordinator_id)?;
        let session = self.validate_local_session(session, true)?;
        self.maintain_session(session, expected, coordinator_id, SessionMaintenance::Clear)
            .await?
    }

    pub async fn retire_session_history(
        &self,
        session: agent_protocol::AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
        coordinator_id: &str,
    ) -> TalosResult<()> {
        Self::validate_coordinator_id(coordinator_id)?;
        let session = self.validate_local_session(session, false)?;
        self.maintain_session(
            session,
            expected,
            coordinator_id,
            SessionMaintenance::Retire,
        )
        .await?
    }

    pub async fn close_session_resources(
        &self,
        session: agent_protocol::AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
        coordinator_id: &str,
    ) -> TalosResult<()> {
        Self::validate_coordinator_id(coordinator_id)?;
        let session = self.validate_local_session(session, true)?;
        self.maintain_session(session, expected, coordinator_id, SessionMaintenance::Close)
            .await?
    }

    pub async fn fork_session_history_typed(
        &self,
        mut params: agent_protocol::AgentSessionForkParams,
        coordinator_id: &str,
    ) -> TalosResult<i64> {
        Self::validate_coordinator_id(coordinator_id)?;
        if params.source.bound_agent_id.is_some()
            || params.source.provider_kind != params.target.provider_kind
            || params.source.bound_agent_id != params.target.bound_agent_id
        {
            return Err(invalid_request());
        }
        params.source = self.validate_local_session(params.source, true)?;
        params.target = self.validate_local_session(params.target, true)?;
        self.fork_session_history(params, coordinator_id).await
    }

    pub async fn import_subagents_typed(
        &self,
        root: agent_protocol::AgentSessionContext,
        children: Vec<agent_protocol::ChildSession>,
    ) -> TalosResult<()> {
        let root = self.validate_local_session(root, true)?;
        self.import_subagents(root, children, /*register*/ false)
            .await
    }

    pub async fn session_subagents_typed(
        &self,
        root: agent_protocol::AgentSessionContext,
        page: talos_types::SessionSubagentsRequest,
    ) -> TalosResult<agent_protocol::ChildPage> {
        let root = self.validate_local_session(root, false)?;
        self.session_subagents(root, page).await
    }

    pub async fn automation_typed(
        &self,
        mut context: agent_protocol::AgentContext,
        coordinator_id: &str,
        bind: &LocalResourceBinder,
        command: agent_protocol::AutomationCommand,
    ) -> TalosResult<agent_protocol::AutomationReply> {
        Self::validate_coordinator_id(coordinator_id)?;
        context.session = self.validate_local_session(context.session, false)?;
        let bind = bind.clone();
        self.automation(
            context,
            coordinator_id,
            Arc::new(move |session, _| bind(session)),
            command,
        )
        .await
    }

    pub async fn session_send_typed(
        &self,
        mut context: agent_protocol::AgentContext,
        coordinator_id: &str,
        bind: &LocalResourceBinder,
        owner: String,
        request: talos_types::SessionSendRequest,
    ) -> TalosResult<talos_types::SessionSendResponse> {
        Self::validate_coordinator_id(coordinator_id)?;
        context.session = self.validate_local_session(context.session, true)?;
        let bind = bind.clone();
        self.session_send(
            context,
            coordinator_id,
            owner,
            request,
            Arc::new(move |session, _| bind(session)),
        )
        .await
    }

    pub async fn message_queue_typed(
        &self,
        mut context: agent_protocol::AgentContext,
        coordinator_id: &str,
        bind: &LocalResourceBinder,
        command: agent_protocol::QueueCommand,
    ) -> TalosResult<agent_protocol::QueueReply> {
        Self::validate_coordinator_id(coordinator_id)?;
        context.session = self.validate_local_session(context.session, false)?;
        if self.management_targets.is_some()
            && !matches!(command, agent_protocol::QueueCommand::RefreshBinding)
        {
            return Err(TalosError::authorization_denied());
        }
        let bind = bind.clone();
        #[cfg(any(test, feature = "test-support"))]
        let delivery = self
            .queue_delivery
            .as_ref()
            .filter(|_| matches!(command, agent_protocol::QueueCommand::Start { .. }));
        #[cfg(any(test, feature = "test-support"))]
        if let Some(check) = delivery {
            check(/*committed*/ false)?;
        }
        let reply = self
            .message_queue(
                context,
                coordinator_id,
                command,
                Arc::new(move |session, _| bind(session)),
            )
            .await?;
        #[cfg(any(test, feature = "test-support"))]
        if let Some(check) = delivery {
            check(/*committed*/ true)?;
        }
        Ok(reply)
    }

    pub async fn generate_session_title_typed(
        &self,
        mut params: agent_protocol::AgentSessionTitleParams,
    ) -> TalosResult<Option<agent_protocol::AgentSessionTitleResult>> {
        params.session = self.validate_local_session(params.session, false)?;
        self.session_title(params).await
    }

    pub async fn form_dream_memory_typed(
        &self,
        mut params: agent_protocol::DreamMemoryParams,
        coordinator_id: &str,
        bind: &LocalResourceBinder,
    ) -> TalosResult<agent_protocol::DreamMemoryResult> {
        Self::validate_coordinator_id(coordinator_id)?;
        let session = self.validate_local_session(params.session, true)?;
        params.session = session.clone();
        let _reflection = self.reserve_reflection(&session, coordinator_id)?;
        let _resources = bind(&session).await?;
        let harness = self.harness(&session_instance_key(&session))?;
        tokio::select! {
            biased;
            _ = self.stopped.cancelled() => Err(service_unavailable()),
            result = harness.form_dream_memory(params) => result,
        }
    }

    pub async fn read_execution_payload_typed(
        &self,
        mut params: agent_protocol::AgentExecutionPayloadParams,
    ) -> TalosResult<agent_protocol::AgentExecutionPayloadResult> {
        params.session = self.validate_local_session(params.session, false)?;
        match &self.environment {
            Some(environment) => environment.read_execution_payload(params).await,
            None => {
                self.harness(&session_instance_key(&params.session))?
                    .read_execution_payload(params)
                    .await
            }
        }
    }

    pub async fn read_session_events_typed(
        &self,
        mut params: agent_protocol::AgentSessionEventsParams,
    ) -> TalosResult<agent_protocol::AgentSessionEventsResult> {
        params.session = self.validate_local_session(params.session, false)?;
        match &self.environment {
            Some(environment) => environment.read_session_events(params).await,
            None => {
                self.harness(&session_instance_key(&params.session))?
                    .read_session_events(params)
                    .await
            }
        }
    }

    pub async fn read_session_execution_state_typed(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> TalosResult<Option<agent_protocol::SessionExecutionState>> {
        let session = self.validate_local_session(session, false)?;
        Ok(Some(self.durable_state(&session).await?))
    }

    pub async fn read_workspace_memory_typed(
        &self,
        session: agent_protocol::AgentSessionContext,
    ) -> TalosResult<talos_memory::UserWorkspaceMemorySnapshot> {
        let session = self.validate_local_session(session, true)?;
        self.harness(&session_instance_key(&session))?
            .read_workspace_memory(session)
            .await
    }

    pub async fn update_workspace_memory_typed(
        &self,
        session: agent_protocol::AgentSessionContext,
        update: talos_memory::UserWorkspaceMemoryUpdate,
    ) -> TalosResult<talos_memory::UserWorkspaceMemorySnapshot> {
        let session = self.validate_local_session(session, true)?;
        self.harness(&session_instance_key(&session))?
            .update_workspace_memory(session, update)
            .await
    }

    #[cfg(test)]
    pub(crate) async fn shutdown_target(
        &self,
        key: &talos_agent::ProviderInstanceKey,
        timeout: Duration,
    ) -> TalosResult<()> {
        self.ensure_active()?;
        let harness = self.harness(key)?;
        self.shutdown_harness(key, harness, timeout).await
    }
}
