//! The owner consumes committed execution facts even when no client is attached.
use super::*;
use crate::turns::BoundSession;
use crate::turns::{LocalResourceBinder, QueueResourceBinder};

pub(crate) struct SessionScheduler {
    stop: tokio_util::sync::CancellationToken,
    task: std::sync::Mutex<Option<tokio::task::JoinHandle<()>>>,
}

impl SessionScheduler {
    pub(crate) fn new(stop: tokio_util::sync::CancellationToken) -> Self {
        Self {
            stop,
            task: Default::default(),
        }
    }

    pub(crate) fn is_running(&self) -> bool {
        !self.stop.is_cancelled()
            && self
                .task
                .lock()
                .expect("automation scheduler lock")
                .as_ref()
                .is_some_and(|handle| !handle.is_finished())
    }

    /// Stop the single Session automation scheduler and await any in-flight scan tick.
    pub(crate) async fn stop(&self) -> TalosResult<()> {
        self.stop.cancel();
        let handle = self.task.lock().expect("automation scheduler lock").take();
        if let Some(handle) = handle {
            if let Err(error) = handle.await {
                if error.is_panic() {
                    return Err(TalosError::internal_with_source(
                        "Session automation scheduler task panicked.",
                        error,
                    ));
                }
            }
        }
        Ok(())
    }
}
impl SessionAutomationService {
    pub(crate) fn has_automation_scheduler(&self) -> bool {
        self.live
            .as_ref()
            .is_some_and(|(_, scheduler)| scheduler.is_running())
    }

    pub(crate) fn start_scheduler(self: &Arc<Self>) {
        let Some((_, scheduler)) = &self.live else {
            return;
        };
        let mut slot = scheduler.task.lock().expect("automation scheduler lock");
        if self.turns.live_resource_binder().is_err()
            || scheduler.stop.is_cancelled()
            || slot.is_some()
        {
            return;
        }
        let weak_automation = Arc::downgrade(self);
        let stopped = scheduler.stop.clone();
        let handle = tokio::spawn(async move {
            let mut timer = tokio::time::interval(std::time::Duration::from_secs(1));
            timer.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
            timer.tick().await;
            loop {
                tokio::select! {
                    _ = stopped.cancelled() => return,
                    _ = timer.tick() => {}
                }
                let Some(automation) = weak_automation.upgrade() else {
                    return;
                };
                let Ok(binder) = automation.turns.live_resource_binder() else {
                    return;
                };
                if let Err(error) = automation
                    .scan_automation_at(&binder, chrono::Utc::now().timestamp())
                    .await
                {
                    talos_logging::report_error(&error);
                }
            }
        });
        *slot = Some(handle);
    }
}

impl SessionAutomationService {
    pub async fn scan_automation_at(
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
        self.scan_session_for(id, binder, now, None).await
    }

    pub(super) async fn scan_session_for(
        &self,
        id: &str,
        binder: &LocalResourceBinder,
        now: i64,
        target: Option<&AutomationObjectRef>,
    ) -> TalosResult<()> {
        let _mutation = self.mutations.read().await;
        let binding = self.reauthorize_scheduled_session(id).await?;
        let binder = binder.clone();
        let bind: QueueResourceBinder = Arc::new(move |session, _turn_id| binder(session));
        let session = binding.context();
        let ownership = self.turns.pin_session(id)?;
        self.settle_pending_for(session, target).await?;
        match target {
            None => {
                self.scan(session, now, ownership.as_ref()).await?;
                self.advance_automation(&binding, &bind, now, false).await
            }
            Some(AutomationObjectRef::Loop { loop_id }) => {
                self.scan_loops(session, now, ownership.as_ref(), Some(loop_id))
                    .await?;
                self.dispatch_loop(&binding, &bind, Some(loop_id)).await
            }
            Some(AutomationObjectRef::Goal { goal_id }) => {
                self.continue_goal_for(&binding, &bind, now, false, Some(goal_id))
                    .await
            }
        }
    }

    /// Re-authorize a scheduled run against `SessionService` and `AgentStore` (`enabled && !retired`).
    /// Missing bindings, disabled/retired Agents, or deleted/foreign Sessions fail explicitly.
    pub(crate) async fn reauthorize_scheduled_session(
        &self,
        id: &str,
    ) -> TalosResult<Arc<BoundSession>> {
        let Some((owner, context, peer)) = self.store.binding(id).await? else {
            return Err(TalosError::authorization_denied());
        };
        if owner.is_empty() || !matches!(context.tree_identity, SessionTreeIdentity::Primary) {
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
        if record.session_kind == SessionKind::Work
            || record.session_kind != context.session.session_kind
            || record.tree_root_session_id.is_some()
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
            if let Some(catalog) = self.sessions.agent_store() {
                let entries = catalog
                    .query_catalog(talos_store::agent::AgentCatalogParams {
                        agent_id: Some(agent_id.to_owned()),
                        ..Default::default()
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
        self.turns.bind_scheduled_automation(context, &peer)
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
        self.dispatch_loop(binding, bind, None).await
    }

    async fn dispatch_loop(
        &self,
        binding: &Arc<BoundSession>,
        bind: &QueueResourceBinder,
        target: Option<&str>,
    ) -> TalosResult<()> {
        let session = binding.context();
        let id = &session.session.session_id;
        let pending = self.turns.pending_inputs(id)?;
        let Some(QueuedMessageSource::Loop {
            loop_id,
            occurrence_id,
        }) = pending.first().map(|message| &message.source)
        else {
            return Ok(());
        };
        let object = AutomationObjectRef::Loop {
            loop_id: loop_id.clone(),
        };
        if target.is_some_and(|expected| expected != loop_id)
            || !self.can_dispatch_automation(id, &object).await?
        {
            return Ok(());
        }
        self.reauthorize_scheduled_session(id).await?;
        let Some(reserved) = self.turns.reserve_loop(id, loop_id, occurrence_id).await? else {
            return Ok(());
        };
        let prepared = self
            .prepare_loop(session, loop_id, occurrence_id)
            .await
            .map(|input| {
                input.map(|(input, origin)| {
                    let check = self.automatic_before_commit(origin.clone());
                    (input, origin, check)
                })
            });
        match self
            .turns
            .finish_loop_dispatch(binding, bind, reserved, prepared)
            .await
        {
            Ok(true) => {
                self.forget_explicit_dispatch(id, &object);
                self.emit(id);
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(error) => {
                if !agent_protocol::AgentAdmissionUnconfirmed::contains(&error) {
                    self.failed_loop_admission(loop_id, &error).await?;
                }
                Err(error)
            }
        }
    }
}
