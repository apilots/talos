//! Only explicit idle management can replace an existing native attachment.
//! Initial placement, tool calls and ordinary directory patches keep the existing guard.
use super::{git_identity, linked_checkout, WorktreeService};
use crate::TalosService;
use agent_protocol::{
    acp_binding::{provider_id, AcpBindingKey, Binding, NativeMove, NativePlacement},
    AgentHarness, AgentSessionContext,
};
use std::{path::Path, sync::Arc};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{session::SessionRecord, NativeBindingKey};
use talos_types::{
    AgentProviderKind, NativeWorktreeRecovery, SessionHistoryCursor, SessionWorktreeBinding,
    WorktreeCommand, WorktreeRequest, WorktreeResult,
};

#[derive(Clone)]
pub(super) struct Relocation {
    harness: Option<Arc<dyn AgentHarness>>,
    reset: bool,
    expected: String,
    scope: AgentSessionContext,
    turn: String,
    prior: Binding,
}

impl Relocation {
    fn unchanged(&self, target: &Path) -> bool {
        !self.reset && self.prior.cwd == target && self.prior.moving_to.is_none()
    }

    pub(super) async fn check(
        &self,
        scope: &AgentSessionContext,
        target: Option<&Path>,
    ) -> TalosResult<()> {
        if scope != &self.scope || target.is_none() {
            return Err(TalosError::authorization_denied());
        }
        if self.reset {
            if let Some(harness) = &self.harness {
                harness
                    .relocate_native_session(self.scope.clone(), NativePlacement::Detach)
                    .await?;
            }
        } else if !target.is_some_and(|p| self.unchanged(p)) && !self.prior.fresh {
            if scope.provider_kind != AgentProviderKind::Antigravity
                && self.prior.moving_to.is_none()
                && !self.prior.turn_ends.contains_key(&self.turn)
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "A completed assistant response is required to switch worktrees.",
                ));
            }
            self.harness
                .as_ref()
                .ok_or_else(TalosError::authorization_denied)?
                .relocate_native_session(
                    self.scope.clone(),
                    NativePlacement::Check {
                        turn: self.turn.clone(),
                        target: target
                            .ok_or_else(TalosError::authorization_denied)?
                            .to_owned(),
                    },
                )
                .await?;
        }
        Ok(())
    }
}

impl WorktreeService {
    pub(super) async fn prepare_move(
        &self,
        request: &WorktreeRequest,
        binding: Option<&SessionWorktreeBinding>,
    ) -> TalosResult<Option<NativeMove>> {
        let Some(relocation) = &self.relocation else {
            return Ok(None);
        };
        let target = match binding {
            Some(binding) => binding.checkout_root.clone(),
            None => {
                let original = request
                    .directory
                    .as_ref()
                    .unwrap_or(&relocation.scope.workspace.root);
                let root = tokio::fs::canonicalize(original)
                    .await
                    .map_err(super::path_error)?;
                if let Some(saved) = self
                    .store
                    .worktree_binding(&relocation.scope.workspace.user_id, &request.session_id)
                    .await?
                {
                    if git_identity(&root).await?.git_common_directory != saved.git_common_directory
                    {
                        return Err(TalosError::authorization_denied());
                    }
                }
                root
            }
        };
        if relocation.unchanged(&target) {
            return Ok(None);
        }
        if relocation.reset || relocation.prior.fresh {
            let mut next = relocation.prior.clone();
            if !next.fresh {
                next.archive();
            }
            next.fresh = true;
            next.moving_to = None;
            next.revision += 1;
            next.cwd = target;
            let provider = provider_id(relocation.scope.provider_kind)
                .ok_or_else(TalosError::authorization_denied)?;
            return Ok(Some(NativeMove {
                key: AcpBindingKey::from_context(provider, &relocation.scope),
                expected: relocation.expected.clone(),
                candidate: next.encode()?,
            }));
        }
        let change = relocation
            .harness
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?
            .relocate_native_session(
                relocation.scope.clone(),
                NativePlacement::Transfer {
                    turn: relocation.turn.clone(),
                    target: target.clone(),
                },
            )
            .await?
            .ok_or_else(TalosError::authorization_denied)?;
        if let Some(expected) = binding {
            if linked_checkout(&target).await? != *expected {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The destination changed during the native session switch.",
                ));
            }
        }
        Ok(Some(change))
    }

    pub(super) async fn native_binding(
        &self,
        id: &str,
    ) -> TalosResult<Option<(AgentSessionContext, Binding, String)>> {
        let Some(scope) = self.store.session_scope(id).await? else {
            return Ok(None);
        };
        let Some(provider_id) = provider_id(scope.provider_kind) else {
            return Ok(None);
        };
        let key = NativeBindingKey {
            provider_id,
            provider_kind: scope.provider_kind,
            workspace_id: &scope.workspace.workspace_id,
            user_id: &scope.workspace.user_id,
            bound_agent_id: scope.bound_agent_id.as_deref(),
            session_id: id,
        };
        let Some(json) = self.store.load_native_binding(key).await? else {
            return Ok(None);
        };
        Ok(Some((scope, Binding::decode(&json)?, json)))
    }
}

impl TalosService {
    pub(super) async fn native_recovery(
        &self,
        session: &SessionRecord,
        unavailable: bool,
    ) -> TalosResult<Option<NativeWorktreeRecovery>> {
        if session.provider_kind == AgentProviderKind::Kernel {
            return Ok(None);
        }
        let Some(runtime) = &self.sessions.worktrees else {
            return Ok(None);
        };
        Ok(runtime
            .native_binding(&session.id)
            .await?
            .and_then(|(_, b, _)| {
                (unavailable || b.moving_to.is_some()).then_some(NativeWorktreeRecovery {
                    path: b.cwd,
                    revision: b.revision,
                })
            }))
    }

    pub(super) async fn idle_placement(
        &self,
        session: &SessionRecord,
        scope: AgentSessionContext,
        cursor: SessionHistoryCursor,
        command: WorktreeCommand,
        reset: Option<NativeWorktreeRecovery>,
        operation_id: String,
    ) -> TalosResult<WorktreeResult> {
        let active = self.turns.uses_native_sessions(session);
        let native = if let Some(runtime) = self
            .sessions
            .worktrees
            .as_ref()
            .filter(|_| active || reset.is_some())
        {
            runtime
                .native_binding(&session.id)
                .await?
                .map(|binding| (runtime, binding))
        } else {
            None
        };
        let Some((runtime, (saved, prior, expected))) = native else {
            if reset.is_some() {
                return Err(TalosError::authorization_denied());
            }
            return self
                .sessions
                .worktree_result_for_operation(session, command, operation_id)
                .await;
        };
        if let Some(confirmed) = &reset {
            let current = self
                .sessions
                .worktree_result(session, WorktreeCommand::Read)
                .await?;
            if confirmed.path != prior.cwd
                || confirmed.revision != prior.revision
                || (!current.unavailable && prior.moving_to.is_none())
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The checkout has changed. Refresh recovery options.",
                ));
            }
        }
        if scope.provider_kind != saved.provider_kind
            || scope.bound_agent_id != saved.bound_agent_id
            || scope.workspace.workspace_id != saved.workspace.workspace_id
            || scope.workspace.user_id != saved.workspace.user_id
        {
            return Err(TalosError::authorization_denied());
        }
        let user = scope.workspace.user_id.clone();
        let mut owner = runtime.as_ref().clone();
        owner.relocation = Some(Relocation {
            harness: active
                .then(|| self.turns.placement_harness(&scope))
                .transpose()?,
            reset: reset.is_some(),
            expected,
            scope: saved,
            turn: cursor.completed_turn_id.unwrap_or_default(),
            prior,
        });
        let request = WorktreeRequest {
            session_id: session.id.clone(),
            operation_id,
            directory: self.sessions.resolve_unbound_directory(session).await?,
            caller: None,
            turn_text: vec![],
            command,
        };
        // The same operation emits at most Started and Finished. Idle management returns only the result.
        let (tx, _rx) = tokio::sync::mpsc::channel(4);
        owner.run(&user, request, &tx).await
    }
}
