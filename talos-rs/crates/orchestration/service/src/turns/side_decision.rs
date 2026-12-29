//! Delivery requires an explicit owner action. Discussion Turns never acquire tools.
use super::*;
use talos_types::{SessionSendInput, SessionSendRequest};

pub(super) struct Decision {
    pub side_id: String,
    pub client_request_id: String,
    pub parent_turn_id: Option<String>,
    pub text: String,
}

impl TalosService {
    pub(super) async fn share_side_decision(
        &self,
        actor: &Actor,
        root: &SessionRecord,
        scope: &AgentSessionContext,
        generation: u64,
        decision: Decision,
    ) -> TalosResult<Reply> {
        let Decision {
            side_id,
            client_request_id,
            parent_turn_id,
            text,
        } = decision;
        validate_side_input(&client_request_id, &text)?;
        if parent_turn_id
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid Side decision.",
            ));
        }
        self.side_identity(scope, &side_id, generation).await?;
        let binding = self
            .access
            .load_observation_binding(actor, &side_id)
            .await?;
        let key = format!("side-share:{side_id}:{client_request_id}");
        let _guard = self.turns.send_gates.for_key(&key).write_owned().await;
        let store = self.turns.core.execution_store()?;
        let changed = || {
            TalosError::new(
                ErrorCode::Conflict,
                "Main Session changed. Review the decision again.",
            )
        };
        let Some(expected) = parent_turn_id else {
            let request = SessionSendRequest {
                session_id: root.id.clone(),
                client_request_id: key,
                input: SessionSendInput::Text { text },
            };
            let reply = self
                .turns
                .session_send(
                    root,
                    request,
                    crate::turns::tools::send::SendTarget::Idle { generation },
                )
                .await?;
            self.turns.observe_execution(root, u64::MAX);
            return Ok(Reply::Shared { turn: reply.turn });
        };
        let hash = serde_json::to_vec(&(&expected, &text))
            .map_err(|e| TalosError::internal_with_source("Encode Side decision", e))?;
        let command = AgentCommandIdentity {
            command: IdempotentCommand::TurnInput,
            idempotency_key: key,
            request_id: client_request_id,
            request_hash: format!("{:x}", Sha256::digest(hash)),
        };
        if let Some(prior) = store.command_replay(scope, &command).await? {
            return Ok(Reply::Shared {
                turn: AgentTurnRef::new(&root.id, prior.turn_id),
            });
        }
        let active = self
            .get_active_turn(actor, &root.id)
            .await?
            .active_turn
            .ok_or_else(changed)?;
        if active.pending_input.is_some() || active.active_turn.identity.turn_id != expected {
            return Err(changed());
        }
        let sender = crate::turns::subagent::SubagentService {
            store: store.clone(),
            session: self.sessions.build_agent_session_context(&binding).await?,
            execution: None,
        };
        let mut input = sender.prepare_side_report(scope, text).await?;
        if input.identity != active.active_turn.identity {
            return Err(changed());
        }
        input.command = Some(command);
        self.turns.admit_running_input(root, input).await?;
        Ok(Reply::Shared {
            turn: active.active_turn.identity,
        })
    }
}
