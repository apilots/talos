//! Session automation policy. The original Turn owner performs all execution.
pub(crate) use super::dispatch::automation_object;
#[cfg(test)]
pub(crate) use super::management::next_due_at;
use crate::sessions::SessionService;
use crate::turns::{SessionMessageQueueService, TurnService};
use agent_protocol::AgentContext;
use futures_util::future::BoxFuture;
use std::collections::HashMap;
use std::sync::{Arc, Mutex, RwLock, Weak};
use talos_agent_api::AgentTurnRef;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{SqliteExecutionAutomationStore, SqliteExecutionStore};
use talos_types::*;

/// Resolve the protected Skill in this workspace.
pub trait AutomationSkillResolver: Send + Sync {
    fn resolve<'a>(
        &'a self,
        session: &'a AgentContext,
        mode: AutomationMode,
    ) -> BoxFuture<'a, TalosResult<SkillSelector>>;
}
pub(crate) enum AutomationCaller<'a> {
    User,
    Model {
        caller: &'a AgentCaller,
        call_id: &'a str,
    },
}
#[derive(Clone)]
pub(crate) struct SessionAutomationService {
    pub(crate) store: SqliteExecutionAutomationStore,
    pub(crate) execution: Arc<SqliteExecutionStore>,
    pub(crate) sessions: Arc<SessionService>,
    pub(crate) turns: Arc<TurnService>,
    pub(crate) agent_metadata: Arc<RwLock<Option<Arc<dyn talos_store::agent::AgentStore>>>>,
    pub(crate) mutations: Arc<tokio::sync::RwLock<()>>,
    pub(super) queue: SessionMessageQueueService,
    #[cfg(not(test))]
    resolver: Arc<dyn AutomationSkillResolver>,
    #[cfg(test)]
    pub(crate) resolver: Arc<RwLock<Arc<dyn AutomationSkillResolver>>>,
    changed: tokio::sync::broadcast::Sender<AutomationChangedNotification>,
    gates: Arc<Mutex<HashMap<String, Weak<tokio::sync::Mutex<()>>>>>,
    pub(super) explicit_dispatch:
        Arc<Mutex<HashMap<String, Vec<super::dispatch::ExplicitDispatch>>>>,
}
impl SessionAutomationService {
    pub(crate) fn new(
        store: SqliteExecutionAutomationStore,
        execution: Arc<SqliteExecutionStore>,
        sessions: Arc<SessionService>,
        turns: Arc<TurnService>,
        resolver: Arc<dyn AutomationSkillResolver>,
    ) -> Self {
        let queue = turns.message_queue_service().clone();
        Self {
            store,
            execution,
            sessions,
            turns,
            agent_metadata: Default::default(),
            mutations: Default::default(),
            queue,
            #[cfg(not(test))]
            resolver,
            #[cfg(test)]
            resolver: Arc::new(RwLock::new(resolver)),
            changed: tokio::sync::broadcast::channel(128).0,
            gates: Default::default(),
            explicit_dispatch: Default::default(),
        }
    }

    pub(crate) fn set_agent_metadata(&self, store: Arc<dyn talos_store::agent::AgentStore>) {
        *self
            .agent_metadata
            .write()
            .expect("automation agent metadata lock") = Some(store);
    }

    pub(crate) fn agent_store(&self) -> Option<Arc<dyn talos_store::agent::AgentStore>> {
        self.agent_metadata
            .read()
            .expect("automation agent metadata lock")
            .clone()
    }

    #[cfg(test)]
    pub(crate) fn set_skill_resolver(&self, resolver: Arc<dyn AutomationSkillResolver>) {
        *self.resolver.write().expect("skill resolver lock") = resolver;
    }

    fn skill_resolver(&self) -> Arc<dyn AutomationSkillResolver> {
        #[cfg(not(test))]
        {
            self.resolver.clone()
        }
        #[cfg(test)]
        {
            self.resolver.read().expect("skill resolver lock").clone()
        }
    }

    pub(crate) async fn write_lock(&self) -> tokio::sync::OwnedRwLockWriteGuard<()> {
        self.mutations.clone().write_owned().await
    }
    pub(crate) fn subscribe_changed(
        &self,
    ) -> tokio::sync::broadcast::Receiver<AutomationChangedNotification> {
        self.changed.subscribe()
    }
    pub(crate) fn emit(&self, session: &str) {
        let _ = self.changed.send(AutomationChangedNotification {
            session_id: session.into(),
        });
    }
    pub(crate) async fn lock(&self, session: &str) -> tokio::sync::OwnedMutexGuard<()> {
        let gate = {
            let mut gates = self.gates.lock().expect("automation gates");
            // Match the existing admission gates: live guards/waiters retain
            // their gate, while idle Session keys are reclaimed on use.
            gates.retain(|_, gate| gate.strong_count() > 0);
            if let Some(gate) = gates.get(session).and_then(Weak::upgrade) {
                gate
            } else {
                let gate = Arc::new(tokio::sync::Mutex::new(()));
                gates.insert(session.into(), Arc::downgrade(&gate));
                gate
            }
        };
        gate.lock_owned().await
    }
    pub async fn snapshot(&self, session_id: &str) -> TalosResult<SessionAutomationSnapshot> {
        self.store.snapshot(session_id).await
    }
    pub(crate) async fn initial_input(&self, turn: &AgentTurnRef) -> TalosResult<AgentUserInput> {
        let active = self
            .store
            .active_turn(&turn.session_id)
            .await?
            .filter(|a| a.0 == *turn)
            .ok_or_else(conflict)?;
        active.2.ok_or_else(conflict)?;
        self.store.initial_user_input(turn).await?.ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceNotFound,
                "The original User input is not available.",
            )
        })
    }
    pub(crate) async fn validate_mode(
        &self,
        session: &str,
        mode: AutomationMode,
        own_turn: Option<&str>,
        own_message: Option<&str>,
    ) -> TalosResult<()> {
        let snapshot = self.store.snapshot(session).await?;
        if snapshot
            .goal
            .is_some_and(|g| matches!(g.status, GoalStatus::Active | GoalStatus::Paused))
            || (mode == AutomationMode::Goal && !snapshot.loops.is_empty())
        {
            return Err(conflict());
        }
        for message in self.queue.list(session)?.messages {
            if Some(message.id.as_str()) == own_message {
                continue;
            }
            if let Some(pending) = explicit_automation_mode(&message.input)? {
                // Preserve the original queue identity as the canonical initial
                // User message ID. Equality of prompt text is not an identity.
                if let Some(turn_id) = own_turn {
                    if self.queue.is_reserved(&message.id, session)?
                        && self
                            .store
                            .active_turn(session)
                            .await?
                            .is_some_and(|active| {
                                active.0.turn_id == turn_id
                                    && active.2.as_deref() == Some(message.id.as_str())
                            })
                    {
                        continue;
                    }
                }
                if mode == AutomationMode::Goal || pending == AutomationMode::Goal {
                    return Err(conflict());
                }
            }
        }
        if let Some(active) = self.store.active_turn(session).await? {
            if Some(active.0.turn_id.as_str()) != own_turn {
                if let Some(pending) =
                    explicit_automation_mode(&self.initial_input(&active.0).await?)?
                {
                    if mode == AutomationMode::Goal || pending == AutomationMode::Goal {
                        return Err(conflict());
                    }
                }
                if let Some(origin) = self.store.origin(&active.0).await? {
                    if matches!(
                        (mode, origin),
                        (AutomationMode::Goal, AutomationTurnOrigin::Loop { .. })
                            | (AutomationMode::Loop, AutomationTurnOrigin::Goal { .. })
                    ) {
                        return Err(conflict());
                    }
                }
            }
        }
        Ok(())
    }
    pub(crate) async fn validate_user_input(
        &self,
        session: &str,
        input: &AgentUserInput,
        own_message: Option<&str>,
    ) -> TalosResult<()> {
        if let Some(mode) = explicit_automation_mode(input)? {
            self.validate_mode(session, mode, None, own_message).await?;
        }
        Ok(())
    }
    pub(crate) async fn skill_input(
        &self,
        session: &AgentContext,
        mode: AutomationMode,
        text: String,
    ) -> TalosResult<AgentUserInput> {
        let resolver = self.skill_resolver();
        let selector = resolver.resolve(session, mode).await?;
        if selector.name.as_deref() != Some(mode.skill_name()) {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "The protected automation Skill is unavailable.",
            ));
        }
        let path = selector
            .path
            .filter(|p| !p.as_os_str().is_empty())
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "The protected automation Skill is unavailable.",
                )
            })?;
        Ok(AgentUserInput {
            content: vec![
                AgentUserContent::Text { text },
                AgentUserContent::SkillSelection {
                    name: mode.skill_name().into(),
                    path: path.to_string_lossy().into_owned(),
                },
            ],
        })
    }
    pub(crate) async fn normalize_activation(
        &self,
        session: &AgentContext,
        mut input: AgentUserInput,
    ) -> TalosResult<AgentUserInput> {
        if let Some(mode) = explicit_automation_mode(&input)? {
            let selected = self.skill_input(session, mode, String::new()).await?;
            input.content.retain(|c|!matches!(c,AgentUserContent::SkillSelection{name,..} if name=="goal" || name=="loop"));
            input.content.extend(
                selected
                    .content
                    .into_iter()
                    .filter(|c| matches!(c, AgentUserContent::SkillSelection { .. })),
            );
        }
        Ok(input)
    }
    pub(crate) async fn enqueue_loop(
        &self,
        session: &AgentContext,
        task: &SessionLoop,
    ) -> TalosResult<()> {
        if let Some(active) = self.store.active_turn(&session.session.session_id).await? {
            if matches!(self.store.origin(&active.0).await?,Some(AutomationTurnOrigin::Loop{loop_id,..}) if loop_id==task.id)
            {
                return Ok(());
            }
        }
        let input = self
            .skill_input(session, AutomationMode::Loop, task.prompt.clone())
            .await?;
        let mut claimed = task.clone();
        if task.next_due_at.is_some() {
            // The durable compare-and-update wins a deadline before touching
            // any process-local queue. Another embedded owner loses this CAS.
            claimed.next_due_at = None;
            match self.store.replace_loop(task, &claimed).await {
                Ok(()) => {}
                Err(error) if error.is_code(ErrorCode::Conflict) => return Ok(()),
                Err(error) => return Err(error),
            }
        }
        self.enqueue_prepared_loop(session, &claimed, input).await?;
        self.emit(&session.session.session_id);
        Ok(())
    }
    async fn enqueue_prepared_loop(
        &self,
        session: &AgentContext,
        task: &SessionLoop,
        input: AgentUserInput,
    ) -> TalosResult<()> {
        match self.turns.with_queue_write(|| {
            self.queue.add_loop(
                &session.session.session_id,
                input,
                task.id.clone(),
                format!("occ_{}", uuid::Uuid::now_v7().simple()),
            )
        }) {
            Ok(_) => Ok(()),
            Err(error) if error.is_code(ErrorCode::MessageQueueFull) => {
                let mut next = task.clone();
                next.status = LoopStatus::Stopped;
                next.stop_reason = Some(LoopStopReason::QueueFull);
                next.reason = Some("Session queue is full.".into());
                next.next_due_at = None;
                self.store.replace_loop(task, &next).await?;
                self.emit(&session.session.session_id);
                Ok(())
            }
            Err(error) => Err(error),
        }
    }
    /// Original queue admission materializes the latest configuration. The Store
    /// checks the same revision/state again inside durable admission.
    pub(crate) async fn prepare_loop(
        &self,
        session: &AgentContext,
        loop_id: &str,
        occurrence_id: &str,
    ) -> TalosResult<Option<(AgentUserInput, AutomationTurnOrigin)>> {
        let task = match self.store.loop_task(loop_id).await {
            Ok(task) => task,
            Err(e) if e.is_code(ErrorCode::ResourceNotFound) => return Ok(None),
            Err(e) => return Err(e),
        };
        if task.session_id != session.session.session_id || task.status != LoopStatus::Active {
            return Ok(None);
        }
        Ok(Some((
            self.skill_input(session, AutomationMode::Loop, task.prompt.clone())
                .await?,
            AutomationTurnOrigin::Loop {
                loop_id: task.id,
                occurrence_id: occurrence_id.into(),
                config_revision: task.config_revision,
            },
        )))
    }
}

pub(in crate::automation) fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Session automation conflicts with an existing definition or activation.",
    )
}
pub(in crate::automation) fn invalid(message: &'static str) -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, message)
}
pub(in crate::automation) fn changed_revision() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Automation configuration changed; refresh before editing.",
    )
}
pub(in crate::automation) fn next_revision(revision: u64) -> TalosResult<u64> {
    revision
        .checked_add(1)
        .ok_or_else(|| TalosError::internal("Automation revision overflow."))
}
pub(in crate::automation) fn next_due(now: i64, minutes: u32) -> TalosResult<i64> {
    now.checked_add(i64::from(minutes) * 60)
        .ok_or_else(|| invalid("Automation interval is too large."))
}

impl SessionAutomationService {
    pub(crate) async fn failed_loop_admission(
        &self,
        loop_id: &str,
        error: &TalosError,
    ) -> TalosResult<()> {
        let task = match self.store.loop_task(loop_id).await {
            Ok(task) => task,
            Err(e) if e.is_code(ErrorCode::ResourceNotFound) => return Ok(()),
            Err(e) => return Err(e),
        };
        if task.status != LoopStatus::Active {
            self.queue.remove_loop(&task.session_id, &task.id)?;
            return Ok(());
        }
        if !error.is_code(ErrorCode::Conflict)
            && !error.is_code(ErrorCode::ActiveTurnRunning)
            && !error.is_code(ErrorCode::SessionHeld)
        {
            self.stop(
                &task,
                LoopStopReason::ExecutionFailed,
                Some(error.to_api_error().message),
                chrono::Utc::now().timestamp(),
            )
            .await?;
        }
        Ok(())
    }
}

impl SessionAutomationService {
    /// Preserve updated idle settings even when the Session has no automation.
    /// A binding alone does not create or schedule any automation.
    pub(crate) async fn refresh_context(
        &self,
        context: &AgentContext,
        peer: &str,
        idle_refresh: bool,
    ) -> TalosResult<()> {
        let id = &context.session.session_id;
        if !matches!(context.tree_identity, SessionTreeIdentity::Primary) {
            return Ok(());
        }
        let Some((owner, previous, remote, saved_peer)) = self.store.binding(id).await? else {
            if idle_refresh && self.execution.session_scope(id).await?.is_some() {
                let owner = &context.session.workspace.user_id;
                self.store
                    .register_session(owner, context, false, peer)
                    .await?;
            }
            return Ok(());
        };
        if remote {
            return Err(TalosError::authorization_denied());
        }
        if &previous != context || saved_peer != peer {
            self.store
                .register_session(&owner, context, remote, peer)
                .await?;
        }
        Ok(())
    }

    pub(crate) async fn refresh_session_binding(
        &self,
        session: &crate::automation::SessionRecord,
    ) -> TalosResult<()> {
        let automation = self.clone();
        let before_commit: crate::turns::QueueBeforeCommit = Box::pin(async move {
            let guard = automation.write_lock().await;
            Ok(Box::new(guard) as Box<dyn Send>)
        });
        let context = self
            .sessions
            .build_prepared_agent_context(session, AgentTurnRef::new(&session.id, ""), None)
            .await?;
        let automation = self.clone();
        let peer = self.turns.require_peer_id()?;
        let hook_context = context.clone();
        let hook: crate::turns::QueueBeforeCommit = Box::pin(async move {
            let guard = automation.write_lock().await;
            let validated = automation
                .turns
                .validate_local_session(hook_context.session.clone(), false)?;
            let mut normalized = hook_context;
            normalized.session = validated;
            let bound = automation.turns.bind_session(normalized, &peer)?;
            automation
                .refresh_context(bound.context(), &bound.peer, true)
                .await?;
            Ok(Box::new(guard) as Box<dyn Send>)
        });
        drop(before_commit);
        self.turns
            .queue_command_with_hook(
                session,
                agent_protocol::QueueCommand::RefreshBinding,
                Some(hook),
            )
            .await
            .map(|_| ())
    }

    pub(crate) async fn settle_if_bound(&self, session_id: &str) -> TalosResult<()> {
        if let Some((_, context, _, _)) = self.store.binding(session_id).await? {
            self.settle_pending(&context).await?;
        }
        Ok(())
    }

    /// Watch automation snapshot changes for a Session without waking sleeping execution.
    pub(crate) async fn watch(
        &self,
        session: crate::automation::SessionRecord,
    ) -> tokio::sync::broadcast::Receiver<AutomationChangedNotification> {
        let automation = self.clone();
        let (tx, rx) = tokio::sync::broadcast::channel(8);
        let ready = automation
            .sessions
            .ensure_execution_supported(&session.id)
            .await
            .is_ok();
        let mut previous = if ready {
            automation.snapshot(&session.id).await.ok()
        } else {
            None
        };
        tokio::spawn(async move {
            let mut changes = automation.subscribe_changed();
            loop {
                if previous.is_none() {
                    tokio::select! {
                        _ = tx.closed() => return,
                        _ = tokio::time::sleep(std::time::Duration::from_secs(5)) => {}
                    }
                    if automation
                        .sessions
                        .ensure_execution_supported(&session.id)
                        .await
                        .is_err()
                    {
                        continue;
                    }
                } else {
                    loop {
                        tokio::select! {
                            _ = tx.closed() => return,
                            recv = changes.recv() => match recv {
                                Ok(change) if change.session_id == session.id => break,
                                Ok(_) => continue,
                                Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => break,
                                Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
                            }
                        }
                    }
                }
                let Ok(current) = automation.snapshot(&session.id).await else {
                    previous = None;
                    continue;
                };
                if previous.as_ref().is_none_or(|prev| prev != &current) {
                    if !automation.turns.has_local_delivery(&session.id) {
                        automation.turns.observe_execution(&session, u64::MAX);
                    }
                    let _ = tx.send(AutomationChangedNotification {
                        session_id: session.id.clone(),
                    });
                }
                previous = Some(current);
            }
        });
        rx
    }
}
