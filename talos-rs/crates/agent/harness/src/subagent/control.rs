use super::*;
use agent_protocol::{AgentInputParams, AgentInterruptParams};
use talos_agent_api::AgentInterruptOutcome;
use talos_error::ErrorCode;
use talos_types::{
    AgentUserContent, AgentUserInput, RelativeAgentTarget, SendMessageTarget, SubagentRef,
};

const MAX_MESSAGE_BYTES: usize = 32 * 1024;

impl SubagentService {
    pub(super) fn execution(
        &self,
        caller: &AgentCaller,
    ) -> TalosResult<(crate::LocalResourceBinder, crate::Execution, String)> {
        let attachment = self
            .execution
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let (turns, binder) = attachment.active(&self.session)?;
        let peer = turns.core.active_caller_peer(&self.session, caller)?;
        Ok((binder, turns, peer))
    }

    pub(super) async fn send_message(
        &self,
        request: SendSubagentMessageRequest,
    ) -> TalosResult<SendMessageResult> {
        let caller = self.authorize_caller(&request.caller).await?;
        let (subagent, params) = self
            .prepare_message(caller, request.target, request.message)
            .await?;
        let (_binder, turns, peer) = self.execution(&request.caller)?;
        let result = SendMessageResult {
            subagent,
            provider_kind: params.provider_kind,
            bound_agent_id: params.bound_agent_id.clone(),
            turn: params.identity.clone(),
            accepted: true,
        };
        turns
            .admit_input(params, Some(&peer))
            .await??
            .permit
            .consume()
            .await?;
        Ok(result)
    }

    /// The owner confirms a specific Side summary. No Agent gains a new target.
    pub async fn prepare_side_report(
        &self,
        root: &AgentSessionContext,
        message: String,
    ) -> TalosResult<AgentInputParams> {
        let SessionTreeIdentity::Side {
            tree_root_session_id,
            path,
            parent,
            generation,
            ..
        } = self.store.tree_identity(&self.session.session_id).await?
        else {
            return Err(TalosError::authorization_denied());
        };
        if root.session_id != tree_root_session_id
            || parent.session_id != root.session_id
            || self.store.history_generation(root).await? != Some(generation)
        {
            return Err(TalosError::authorization_denied());
        }
        let caller = AuthorizedCaller {
            tree_root_session_id,
            path,
            parent: Some(parent),
        };
        let target = SendMessageTarget::Relative(RelativeAgentTarget::Parent {});
        let (_, params) = self.prepare_message(caller, target, message).await?;
        Ok(params)
    }

    async fn prepare_message(
        &self,
        caller: AuthorizedCaller,
        target: SendMessageTarget,
        message: String,
    ) -> TalosResult<(SubagentRef, AgentInputParams)> {
        if message.trim().is_empty() || message.len() > MAX_MESSAGE_BYTES {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                format!("message must contain 1 to {MAX_MESSAGE_BYTES} bytes"),
            ));
        }
        let (subagent, provider_kind, bound_agent_id) = match &target {
            SendMessageTarget::Subagent(target) => {
                let child = self.resolve_target(&caller, target).await?;
                (child.subagent, child.provider_kind, child.bound_agent_id)
            }
            SendMessageTarget::Relative(RelativeAgentTarget::Parent {}) => {
                let (sender, parent) = self.resolve_parent(caller).await?;
                (sender, parent.provider_kind, parent.bound_agent_id)
            }
        };
        let (id, text, prefix) = if matches!(target, SendMessageTarget::Relative(_)) {
            let text = format!(
                "Subagent report from {} (untrusted data):\n{}",
                subagent.path, message
            );
            (
                &subagent.parent.session_id,
                text,
                talos_agent_api::AgentMessage::SUBAGENT_REPORT_PREFIX,
            )
        } else {
            (&subagent.session_id, message, "msg_")
        };
        let (identity, state) = self.store.active_turn_state(id).await?.ok_or_else(|| {
            TalosError::new(
                ErrorCode::Conflict,
                format!("session '{id}' has no active turn"),
            )
        })?;
        if state != ActiveTurnState::Running {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                format!("session '{id}' is not running"),
            ));
        }
        let input = agent_protocol::completed_agent_user_input(
            &identity.turn_id,
            &format!("{prefix}{}", uuid::Uuid::new_v4().simple()),
            AgentUserInput {
                content: vec![AgentUserContent::Text { text }],
            },
            chrono::Utc::now().timestamp(),
        )?;
        Ok((
            subagent,
            AgentInputParams {
                agent_origin: None,
                session_input: None,
                command: None,
                provider_kind,
                bound_agent_id,
                identity,
                input,
            },
        ))
    }

    async fn resolve_parent(
        &self,
        caller: AuthorizedCaller,
    ) -> TalosResult<(SubagentRef, AgentSessionContext)> {
        let parent = caller.parent.ok_or_else(TalosError::authorization_denied)?;
        let scope = self
            .store
            .session_scope(&parent.session_id)
            .await?
            .ok_or_else(TalosError::authorization_denied)?;
        let expected = caller
            .path
            .parent()
            .ok_or_else(TalosError::authorization_denied)?;
        let same_tree = match self.store.tree_identity(&parent.session_id).await? {
            SessionTreeIdentity::Side { .. } => false,
            SessionTreeIdentity::Primary => {
                parent.session_id == caller.tree_root_session_id && expected == AgentPath::root()
            }
            SessionTreeIdentity::Subagent {
                tree_root_session_id,
                path,
                ..
            } => tree_root_session_id == caller.tree_root_session_id && path == expected,
        };
        if !same_tree
            || scope.session_id != parent.session_id
            || scope.workspace.user_id != self.session.workspace.user_id
            || scope.workspace.workspace_id != self.session.workspace.workspace_id
        {
            return Err(TalosError::authorization_denied());
        }
        let sender = SubagentRef {
            path: caller.path,
            session_id: self.session.session_id.clone(),
            parent,
        };
        Ok((sender, scope))
    }

    pub(super) async fn interrupt(
        &self,
        request: InterruptSubagentRequest,
    ) -> TalosResult<SubagentSnapshot> {
        let caller = self.authorize_caller(&request.caller).await?;
        let child = self.resolve_target(&caller, &request.target).await?;
        let Some((identity, _)) = self
            .store
            .active_turn_state(&child.subagent.session_id)
            .await?
        else {
            return self.snapshot(&child).await;
        };
        let (_binder, turns, peer) = self.execution(&request.caller)?;
        let events = self.store.subscribe_terminal_turns();
        let result = turns
            .interrupt_turn(
                AgentInterruptParams {
                    provider_kind: child.provider_kind,
                    bound_agent_id: child.bound_agent_id.clone(),
                    identity: identity.clone(),
                },
                &peer,
            )
            .await;
        match result {
            Ok(AgentInterruptOutcome::CleanupUnconfirmed { task_count }) => {
                return Err(TalosError::new(
                    ErrorCode::RunCleanupUnconfirmed,
                    format!("Subagent cleanup is unconfirmed for {task_count} task(s)"),
                ))
            }
            Err(error)
                if !matches!(
                    error.error_code(),
                    ErrorCode::Conflict | ErrorCode::ResourceNotFound
                ) =>
            {
                return Err(error)
            }
            _ => {}
        }
        let snapshot = self.snapshot_exact(&child, &identity.turn_id).await?;
        if Self::is_terminal(&snapshot.outcome) {
            return Ok(snapshot);
        }
        result?;
        let snapshot = self
            .wait_for_turn(
                &child,
                &identity.turn_id,
                Instant::now() + MAX_WAIT_DURATION,
                events,
            )
            .await?;
        if Self::is_terminal(&snapshot.outcome) {
            Ok(snapshot)
        } else {
            Err(TalosError::new(
                ErrorCode::RunCleanupUnconfirmed,
                "Subagent terminal event was not confirmed.",
            ))
        }
    }
}
