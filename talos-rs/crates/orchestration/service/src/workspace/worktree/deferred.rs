//! Only the Agent's explicit CLI request can schedule a conversational switch.
//! Reconcile on the existing idle tick, including after a host restart.
use super::{git, git_identity, path_error};
use crate::{Actor, TalosService};
use talos_agent_api::{
    AgentEventPayload, AgentStopReason, AgentSystemNotice, AgentTurnRef, SystemNoticeContent,
    TimelineSystemNotice,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{session::SessionRecord, PendingWorktreeSwitch};
use talos_types::{
    GitPlacement, GitWorktreeResponse, SessionKind, TalosTimelineNoticeLevel, WorktreeCommand,
    WorktreeRequest, WorktreeSwitch, WorktreeSwitchState as State, WorktreeSwitchStatus,
};

// A repository replacement can keep all of its old path strings.
async fn source_identity(
    path: Option<&std::path::Path>,
) -> TalosResult<Option<(talos_types::SessionWorktreeBinding, String)>> {
    let Some(path) = path else {
        return Ok(None);
    };
    let binding = git_identity(path).await?;
    let metadata = tokio::fs::metadata(&binding.git_common_directory)
        .await
        .map_err(path_error)?;
    #[cfg(unix)]
    let key = {
        use std::os::unix::fs::MetadataExt;
        format!("{}:{}", metadata.dev(), metadata.ino())
    };
    #[cfg(not(unix))]
    let key = format!("{:?}", metadata.created().map_err(path_error)?);
    Ok(Some((binding, key)))
}

impl TalosService {
    pub(super) async fn latest_switch(
        &self,
        session: &SessionRecord,
        operation: Option<&str>,
    ) -> TalosResult<Option<WorktreeSwitchStatus>> {
        let Some(runtime) = &self.sessions.worktrees else {
            return Ok(None);
        };
        runtime
            .store
            .latest_switch(
                &session.id,
                &self.sessions.workspace_user_id(&session.binding()).await?,
                operation,
            )
            .await
    }

    pub(super) async fn defer_worktree(
        &self,
        session: &SessionRecord,
        request: String,
        resume: bool,
        mut change: WorktreeSwitch,
    ) -> TalosResult<GitWorktreeResponse> {
        if request.trim().is_empty()
            || request.len() > 128
            || session.tree_root_session_id.is_some()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "A request ID and a standard root Session are required.",
            ));
        }
        let id = &session.id;
        self.sessions.ensure_execution_supported(id).await?;
        let runtime = self
            .sessions
            .worktrees
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let user = self.sessions.workspace_user_id(&session.binding()).await?;
        let (active, state) = runtime.store.active_turn_state(id).await?.ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "--defer requires an active Turn.",
            )
        })?;
        if !matches!(state, talos_agent_api::ActiveTurnState::Running) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Wait for the pending user action before changing worktrees.",
            ));
        }
        let directory = self.sessions.resolve_unbound_directory(session).await?;
        let original = runtime.store.worktree_binding(&user, id).await?;
        let source = source_identity(directory.as_deref()).await?;
        if let (Some((root, _)), Some(saved)) = (&source, &original) {
            if root.git_common_directory != saved.git_common_directory {
                return Err(TalosError::authorization_denied());
            }
        }
        if source.is_none() && (original.is_none() || matches!(change, WorktreeSwitch::Unbind)) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Select a Git working directory.",
            ));
        }
        if let WorktreeSwitch::Bind { checkout } = &mut change {
            if !checkout.is_absolute() {
                return Err(TalosError::new(
                    ErrorCode::InvalidPath,
                    "Select an absolute checkout path.",
                ));
            }
            *checkout = tokio::fs::canonicalize(&checkout)
                .await
                .map_err(path_error)?;
        }
        let checkout = original.as_ref().map(|b| b.checkout_root.clone());
        let status = runtime
            .store
            .defer_switch(&PendingWorktreeSwitch {
                session: id.clone(),
                user,
                turn: active.turn_id,
                operation: uuid::Uuid::new_v4().to_string(),
                request,
                change,
                resume,
                message: None,
                source,
                original,
                directory,
            })
            .await?;
        Ok(GitWorktreeResponse {
            checkout,
            deferred: Some(status),
            unavailable: false,
            worktrees: vec![],
            native_recovery: None,
            removal: None,
        })
    }

    pub async fn recover_worktree_switches(&self) -> TalosResult<()> {
        let Some(runtime) = &self.sessions.worktrees else {
            return Ok(());
        };
        for id in runtime.store.ready_switches().await? {
            if let Err(error) = self.finish_switch(&id).await {
                if !error.is_code(ErrorCode::SessionHeld)
                    && !error.is_code(ErrorCode::ActiveTurnRunning)
                {
                    talos_logging::report_error(&error);
                }
            }
        }
        Ok(())
    }

    async fn finish_switch(&self, id: &str) -> TalosResult<()> {
        let _owner = self.turns.pin_session(id)?;
        let Some(runtime) = &self.sessions.worktrees else {
            return Ok(());
        };
        let store = &runtime.store;
        let Some(p) = store.pending_switch(id).await? else {
            return Ok(());
        };
        let Some(record) = self.sessions.load_record(id).await? else {
            return Ok(());
        };
        let identity = AgentTurnRef::new(id, &p.turn);
        let result = self
            .turns
            .run_when_session_idle(id, || self.apply_switch(&p, &identity, &record, store))
            .await;
        let (state, detail) = match result {
            Ok(None) => return Ok(()),
            Ok(Some(None)) => (
                State::Cancelled,
                "Worktree switch cancelled because the Turn did not finish successfully."
                    .to_owned(),
            ),
            Ok(Some(Some((detail, message)))) => {
                if let Some(message) = message {
                    match self
                        .turns
                        .resume_worktree_task(&record, &p, &message, &detail)
                        .await
                    {
                        Ok(()) => (State::Applied, detail),
                        Err(error)
                            if agent_protocol::AgentAdmissionUnconfirmed::contains(&error)
                                || error.is_code(ErrorCode::ActiveTurnRunning) =>
                        {
                            return Err(error)
                        }
                        Err(error) => (
                            State::Failed,
                            format!("{detail} The follow-up could not start. {error}"),
                        ),
                    }
                } else {
                    (State::Applied, detail)
                }
            }
            Err(error) => (State::Failed, format!("Worktree switch failed. {error}")),
        };
        let level = if state == State::Applied {
            TalosTimelineNoticeLevel::Info
        } else {
            TalosTimelineNoticeLevel::Error
        };
        self.turns
            .persist_notice(
                TimelineSystemNotice {
                    identity,
                    occurred_at: chrono::Utc::now().timestamp(),
                    notice: AgentSystemNotice {
                        level,
                        content: SystemNoticeContent::Text(detail.clone()),
                    },
                },
                Some(format!("switch:{}", p.operation)),
                true,
            )
            .await?;
        store
            .finish_switch(
                &p,
                &WorktreeSwitchStatus {
                    operation_id: p.operation.clone(),
                    state: state.clone(),
                    detail: Some(detail),
                },
            )
            .await?;
        if state == State::Applied && !self.turns.pending_inputs(id)?.is_empty() {
            self.turns.dispatch_after_switch(&record).await?;
        }
        Ok(())
    }

    async fn apply_switch(
        &self,
        p: &PendingWorktreeSwitch,
        identity: &AgentTurnRef,
        record: &SessionRecord,
        store: &talos_store::SqliteExecutionStore,
    ) -> TalosResult<Option<(String, Option<String>)>> {
        let id = record.id.as_str();
        let _gate = self
            .execution_gate
            .for_key(talos_types::LOCAL_COMPUTER_ID)
            .write_owned()
            .await;
        let session = self
            .access
            .load_session(&Actor::regular(&record.user_id), id)
            .await?;
        if session.session_kind != SessionKind::Standard
            || session.tree_root_session_id.is_some()
            || self.sessions.workspace_user_id(&session.binding()).await? != p.user
        {
            return Err(TalosError::authorization_denied());
        }
        self.sessions.ensure_execution_supported(id).await?;
        let (scope, cursor) = self.turns.ensure_session_idle(&session.binding()).await?;
        if !matches!(store.settlement(identity).await?,Some((event,_)) if matches!(&event.payload,AgentEventPayload::TurnCompleted(t) if t.stop_reason==AgentStopReason::EndTurn))
        {
            return Ok(None);
        }
        let current = store.worktree_binding(&p.user, id).await?;
        let command = match &p.change {
            WorktreeSwitch::Create {
                branch_name,
                base_ref,
            } => WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: branch_name.clone(),
                    base_ref: base_ref.clone(),
                },
            },
            WorktreeSwitch::Bind { checkout } => WorktreeCommand::Place {
                placement: GitPlacement::BindWorktree {
                    checkout: checkout.clone(),
                },
            },
            WorktreeSwitch::Unbind => WorktreeCommand::Unbind,
        };
        let request = WorktreeRequest {
            session_id: id.to_owned(),
            operation_id: p.operation.clone(),
            command: command.clone(),
            directory: p.directory.clone(),
            caller: None,
            turn_text: vec![],
        };
        let replay = store
            .worktree_operation(&p.user, &request)
            .await?
            .and_then(|r| r.result);
        let resumed = p.resume && store.switch_resumed(p).await?;
        if self.sessions.resolve_unbound_directory(&session).await? != p.directory
            || source_identity(p.directory.as_deref()).await? != p.source
            || (cursor.completed_turn_id.as_deref() != Some(p.turn.as_str()) && !resumed)
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "The source Session changed.",
            ));
        }
        if let Some(done) = replay {
            if current != done.binding {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Worktree receipt is stale.",
                ));
            }
        } else if current == p.original {
            self.idle_placement(&session, scope, cursor, command, None, p.operation.clone())
                .await?;
        } else if !matches!(p.change, WorktreeSwitch::Unbind) || current.is_some() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "The original checkout changed.",
            ));
        }
        let path = self
            .sessions
            .resolve_working_directory(&session)
            .await?
            .ok_or_else(TalosError::authorization_denied)?;
        let head = git(&path, &["rev-parse", "HEAD"]).await?;
        let branch = git(&path, &["rev-parse", "--abbrev-ref", "HEAD"]).await?;
        let detail = format!(
            "Worktree ready at {} ({} @ {}).",
            path.display(),
            branch.trim(),
            head.trim()
        );
        Ok(Some((
            detail,
            p.message.clone().filter(|_| p.resume && !resumed),
        )))
    }
}
