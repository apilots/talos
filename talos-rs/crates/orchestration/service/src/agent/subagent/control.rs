use super::*;
use agent_protocol::{AgentInputParams, AgentInterruptParams};
use talos_agent_api::AgentInterruptOutcome;
use talos_error::ErrorCode;
use talos_types::{AgentUserContent, AgentUserInput};

const MAX_MESSAGE_BYTES: usize = 32 * 1024;

impl SubagentService {
    pub(super) fn execution(
        &self,
        caller: &AgentCaller,
    ) -> TalosResult<(Arc<crate::runtime::ExecutionHost>, String)> {
        let host = self
            .execution
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let host = host.upgrade().filter(|h| !h.is_finished()).ok_or_else(|| {
            TalosError::new(ErrorCode::ServiceUnavailable, "Execution runtime stopped")
        })?;
        let peer = host
            .execution()?
            .active_caller_peer(&self.session, caller)?;
        Ok((host, peer))
    }

    pub(super) async fn send_message(
        &self,
        request: SendSubagentMessageRequest,
    ) -> TalosResult<SendMessageResult> {
        if request.message.trim().is_empty() || request.message.len() > MAX_MESSAGE_BYTES {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                format!("message must contain 1 to {MAX_MESSAGE_BYTES} bytes"),
            ));
        }
        let caller = self.authorize_caller(&request.caller).await?;
        let child = self.resolve_target(&caller, &request.target).await?;
        let id = &child.subagent.session_id;
        let (identity, state) = self.store.active_turn_state(id).await?.ok_or_else(|| {
            TalosError::new(
                ErrorCode::Conflict,
                format!("subagent '{id}' has no active turn"),
            )
        })?;
        if state != ActiveTurnState::Running {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                format!("subagent '{id}' is not running"),
            ));
        }
        let input = agent_protocol::completed_agent_user_input(
            &identity.turn_id,
            &format!("msg_{}", uuid::Uuid::new_v4().simple()),
            AgentUserInput {
                content: vec![AgentUserContent::Text {
                    text: request.message,
                }],
            },
            chrono::Utc::now().timestamp(),
        )?;
        let (host, peer) = self.execution(&request.caller)?;
        host.execution()?
            .admit_input(
                AgentInputParams {
                    session_input: None,
                    command: None,
                    provider_kind: child.provider_kind,
                    bound_agent_id: child.bound_agent_id.clone(),
                    identity: identity.clone(),
                    input,
                },
                Some(&peer),
            )
            .await??
            .permit
            .consume()
            .await?;
        Ok(SendMessageResult {
            subagent: child.subagent,
            agent_id: child
                .bound_agent_id
                .clone()
                .unwrap_or_else(|| child.provider_kind.as_str().to_owned()),
            turn: identity,
            accepted: true,
        })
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
        let (host, peer) = self.execution(&request.caller)?;
        let events = self.store.subscribe_terminal_turns();
        let result = host
            .execution()?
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
