//! The owner consumes committed execution facts even when no client is attached.
use super::*;
use crate::turns::BoundSession;
use crate::turns::{LocalResourceBinder, QueueResourceBinder};

impl SessionAutomationService {
    pub(crate) async fn scan_automation_at(
        &self,
        binder: &LocalResourceBinder,
        now: i64,
    ) -> TalosResult<()> {
        let mut ids = self
            .store
            .active_sessions()
            .await?
            .into_iter()
            .collect::<std::collections::BTreeSet<_>>();
        ids.extend(
            self.store
                .pending_settlements(None)
                .await?
                .into_iter()
                .map(|e| e.identity.session_id),
        );

        for id in ids {
            if let Err(error) = self.scan_session(&id, binder, now).await {
                if !error.is_code(ErrorCode::SessionHeld) {
                    talos_logging::report_error(&error);
                }
            }
        }
        Ok(())
    }

    pub(crate) async fn scan_session(
        &self,
        id: &str,
        binder: &LocalResourceBinder,
        now: i64,
    ) -> TalosResult<()> {
        let _mutation = self.mutations.read().await;
        let binding = self.reauthorize_scheduled_session(id).await?;
        let binder = binder.clone();
        let bind: QueueResourceBinder = Arc::new(move |session, _turn_id| binder(session));
        self.run_automation(&binding, &bind, now).await
    }

    /// Re-authorize a scheduled run against `SessionService` and `AgentStore` (`enabled && !retired`).
    /// Missing bindings, disabled/retired Agents, or deleted/foreign Sessions fail explicitly.
    pub(crate) async fn reauthorize_scheduled_session(
        &self,
        id: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        let Some((owner, context, remote, peer)) = self.store.binding(id).await? else {
            return Err(TalosError::authorization_denied());
        };
        if remote
            || owner.is_empty()
            || !matches!(context.tree_identity, SessionTreeIdentity::Primary)
        {
            return Err(TalosError::authorization_denied());
        }
        if self.execution.is_retired(id).await? {
            return Err(TalosError::new(
                ErrorCode::SessionNotFound,
                "Session retired.",
            ));
        }
        let record = self
            .sessions
            .load_binding(id)
            .await?
            .ok_or_else(|| TalosError::new(ErrorCode::SessionNotFound, "Session not found."))?;
        if record.tree_root_session_id.is_some()
            || record.user_id != owner
            || record.provider_kind != context.session.provider_kind
            || record.bound_agent_id != context.session.bound_agent_id
            || record.workspace_id != context.session.workspace.workspace_id
        {
            return Err(TalosError::authorization_denied());
        }
        let workspace_user = self.sessions.workspace_user_id(&record).await?;
        if workspace_user != context.session.workspace.user_id {
            return Err(TalosError::authorization_denied());
        }
        if let Some(agent_id) = record.bound_agent_id.as_deref() {
            let Some((owner_id, retired)) = self.sessions.find_agent_conversation(id).await? else {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "This Agent is retired or unavailable for new Turns.",
                ));
            };
            if retired || owner_id != agent_id {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "This Agent is retired or unavailable for new Turns.",
                ));
            }
            if let Some(catalog) = self.agent_store() {
                let entries = catalog
                    .query_catalog(talos_store::agent::AgentCatalogParams {
                        agent_id: Some(agent_id.to_owned()),
                    })
                    .await?;
                let active_binding = entries.iter().any(|(node_id, binding)| {
                    node_id == talos_types::LOCAL_COMPUTER_ID
                        && binding.agent_id == agent_id
                        && binding.conversation_session_id.as_deref() == Some(id)
                });
                if !active_binding {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "This Agent is retired or unavailable for new Turns.",
                    ));
                }
            }
            let environment = self
                .sessions
                .local_environment(talos_types::LOCAL_COMPUTER_ID, &record.user_id)
                .await?;
            let definition = environment
                .read_agent_definition(
                    crate::sessions::SessionService::environment_context(
                        &record.user_id,
                        Some(record.workspace_id.clone()),
                    ),
                    agent_protocol::AgentDefinitionReadParams {
                        agent_id: agent_id.to_owned(),
                    },
                )
                .await?;
            if !definition.enabled {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "This Agent is disabled for new conversations.",
                ));
            }
            if definition.provider_kind != record.provider_kind
                || definition.conversation_session_id.as_deref() != Some(id)
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Agent conversation binding is no longer valid.",
                ));
            }
        }
        self.sessions.ensure_execution_supported(id).await?;
        self.turns.core.authorize_queue(&context.session)?;
        self.turns.core.reuse_or_bind_session(context, &peer)
    }

    pub(crate) async fn run_automation(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
    ) -> TalosResult<()> {
        let session = binding.context();
        let id = &session.session.session_id;
        let ownership = self.turns.pin_session(id)?;
        self.settle_pending(session).await?;
        self.scan(session, now, ownership.as_ref()).await?;
        self.advance_automation(binding, bind, now, false).await
    }

    pub(crate) async fn advance_automation(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        now: i64,
        explicit: bool,
    ) -> TalosResult<()> {
        self.advance_loop_queue(binding, bind).await?;
        self.continue_goal(binding, bind, now, explicit).await
    }

    pub(crate) async fn advance_loop_queue(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
    ) -> TalosResult<()> {
        if self
            .turns
            .dispatch_user_queue_if_head(binding, bind)
            .await?
        {
            return Ok(());
        }
        let session = binding.context();
        let id = &session.session.session_id;
        let mut pending = self.turns.queue.lock_dispatch(id).await;
        let queue = self.queue.list(id)?;
        let Some(QueuedMessageSource::Loop {
            loop_id,
            occurrence_id,
        }) = queue.messages.first().map(|m| &m.source)
        else {
            return Ok(());
        };
        if !self
            .can_dispatch_automation(
                id,
                &AutomationObjectRef::Loop {
                    loop_id: loop_id.clone(),
                },
            )
            .await?
        {
            return Ok(());
        }
        self.reauthorize_scheduled_session(id).await?;
        let Some(reserved) = self
            .queue
            .reserve_front(id, Some(&queue.messages[0].source))?
        else {
            return Ok(());
        };
        // Skill lookup cannot block a User enqueue or a newer cancellation.
        drop(pending);
        let prepared = self.prepare_loop(session, loop_id, occurrence_id).await;
        pending = self.turns.queue.lock_dispatch(id).await;
        let result = match prepared {
            Ok(Some((input, origin))) => {
                let before_commit = self.automatic_before_commit(origin.clone());
                self.turns
                    .submit_local_input(
                        binding,
                        bind,
                        input,
                        Some(origin),
                        crate::turns::queue::LocalInputSource::Queue(Some(reserved.message_id())),
                        Some(before_commit),
                    )
                    .await
            }
            Ok(None) => {
                self.queue.discard(reserved)?;
                pending.clear_source_if_empty(self.queue.list(id)?.messages.is_empty());
                pending.notify();
                return Ok(());
            }
            Err(error) => Err(error),
        };
        self.queue.finish_dispatch(reserved, &result)?;
        if let Err(error) = result {
            if !agent_protocol::AgentAdmissionUnconfirmed::contains(&error) {
                self.failed_loop_admission(loop_id, &error).await?;
            }
            pending.notify();
            return Err(error);
        }
        self.forget_explicit_dispatch(
            id,
            &AutomationObjectRef::Loop {
                loop_id: loop_id.clone(),
            },
        );
        self.emit(id);
        pending.clear_source_if_empty(self.queue.list(id)?.messages.is_empty());
        pending.notify();
        Ok(())
    }
}
