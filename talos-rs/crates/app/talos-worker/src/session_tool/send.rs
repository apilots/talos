//! Direct admission for both trusted Kernel calls and authenticated client requests.
use crate::{
    agent::message_queue::LocalInputSource,
    ingress::{QueueResourceBinder, WorkerExecution},
};
use agent_protocol::{AgentContext, AgentInputParams, NodeAuth, SessionInputOrigin};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use talos_agent_api::ActiveTurnState;
use talos_agent_store::WorkerExecutionStore;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentTurnRef, AgentUserContent, AgentUserInput, SandboxApprovalDecision, SessionHistoryInput,
    SessionMessageAuthor, SessionSendInput, SessionSendRequest, SessionSendResponse,
    SessionToolReadRole, SessionToolSendPolicy, SessionToolSendRequest, SessionToolSendResult,
    SessionTreeIdentity,
};

const MAX_HOPS: u8 = 8;
const MAX_TEXT_BYTES: usize = 32 * 1024;

struct PreparedSend {
    owner: String,
    input: AgentUserInput,
    origin: SessionInputOrigin,
}

fn digest(value: &impl serde::Serialize) -> TalosResult<String> {
    let raw = serde_json::to_vec(value)
        .map_err(|e| TalosError::internal_with_source("Encode Session send.", e))?;
    Ok(format!("{:x}", Sha256::digest(raw)))
}

impl PreparedSend {
    async fn prepare(
        store: &WorkerExecutionStore,
        owner: String,
        request: SessionSendRequest,
        caller: Option<&talos_types::AgentCaller>,
    ) -> TalosResult<Self> {
        let SessionSendRequest {
            client_request_id,
            session_id,
            input,
        } = request;
        if client_request_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Missing Session send request ID.",
            ));
        }
        let target_generation = store
            .primary_session_history_state(&session_id, &owner)
            .await?
            .generation;
        let sender = if caller.is_some() {
            SessionMessageAuthor::Agent
        } else {
            SessionMessageAuthor::User
        };
        let mut hops = 0;
        let mut visited = std::collections::BTreeSet::new();
        let caller = if let Some(caller) = caller {
            let generation = super::caller_generation(store, caller, &owner).await?;
            let turn = caller.turn_ref();
            visited.insert(turn.session_id.clone());
            for parent in store.session_origins(&turn, generation).await? {
                hops = hops.max(parent.hops);
                visited.extend(parent.visited);
            }
            Some((turn, generation))
        } else {
            None
        };
        let key = digest(&(&owner, &caller, &client_request_id))?;
        let message_id = format!("msg_{key}");
        let mut history = SessionHistoryInput {
            message_id: message_id.clone(),
            original_message_id: message_id,
            author: sender,
            sender,
        };
        let (text, source) = match &input {
            SessionSendInput::Text { text } => (text.clone(), None),
            SessionSendInput::Forward { turn, message_id } => {
                let generation = store
                    .primary_session_history_state(&turn.session_id, &owner)
                    .await?
                    .generation;
                let message = store
                    .session_forward_message(turn, generation, message_id)
                    .await?;
                let visible = super::read::project(turn, &message)
                    .ok_or_else(TalosError::authorization_denied)?;
                history.author = match visible.role {
                    SessionToolReadRole::User => SessionMessageAuthor::User,
                    SessionToolReadRole::Agent => SessionMessageAuthor::Agent,
                };
                history.original_message_id = message_id.clone();
                visited.insert(turn.session_id.clone());
                for parent in store.session_origins(turn, generation).await? {
                    if parent.history.message_id == *message_id {
                        history.original_message_id = parent.history.original_message_id;
                        history.author = parent.history.author;
                    }
                    hops = hops.max(parent.hops);
                    visited.extend(parent.visited);
                }
                (visible.text, Some((turn.clone(), generation)))
            }
        };
        if text.trim().is_empty() || text.len() > MAX_TEXT_BYTES {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Session text must contain 1 to 32768 bytes.",
            ));
        }
        if visited.contains(&session_id) || hops >= MAX_HOPS {
            return Err(TalosError::authorization_denied());
        }
        let fingerprint = digest(&(
            &key,
            &session_id,
            target_generation,
            &input,
            &source,
            &text,
            &history,
        ))?;
        visited.insert(session_id.clone());
        let origin = SessionInputOrigin {
            hops: hops + 1,
            history,
            fingerprint,
            visited: visited.into_iter().collect(),
            target_session_id: session_id,
            target_generation,
            caller,
            source,
        };
        Ok(Self {
            owner,
            origin,
            input: AgentUserInput {
                content: vec![AgentUserContent::Text { text }],
            },
        })
    }

    async fn recheck(&self, store: &WorkerExecutionStore) -> TalosResult<()> {
        let origin = &self.origin;
        let target = store
            .primary_session_history_state(&origin.target_session_id, &self.owner)
            .await?;
        if target.generation != origin.target_generation {
            return Err(TalosError::authorization_denied());
        }
        for (turn, generation) in origin.source.iter().chain(origin.caller.iter()) {
            let state = store
                .primary_session_history_state(&turn.session_id, &self.owner)
                .await?;
            if state.generation != *generation
                || (origin.caller.as_ref().is_some_and(|(id, _)| id == turn)
                    && state.active_turn_id.as_ref() != Some(&turn.turn_id))
            {
                return Err(TalosError::authorization_denied());
            }
        }
        Ok(())
    }
}

impl super::WorkerSessionToolControl {
    pub(super) async fn send_local(
        &self,
        request: SessionToolSendRequest,
    ) -> TalosResult<SessionToolSendResult> {
        if request.policy == SessionToolSendPolicy::Deny {
            return Err(TalosError::authorization_denied());
        }
        let send = PreparedSend::prepare(
            &self.store,
            request.user_id,
            SessionSendRequest {
                client_request_id: request.call_id,
                session_id: request.session_id,
                input: request.input,
            },
            Some(&request.caller),
        )
        .await?;
        match request.approval {
            Some(approval)
                if approval.decision != SandboxApprovalDecision::AllowOnce
                    || approval.request_fingerprint != send.origin.fingerprint =>
            {
                return Err(TalosError::authorization_denied())
            }
            None if request.policy == SessionToolSendPolicy::RequireConfirmation => {
                return Ok(SessionToolSendResult::RequiresConfirmation {
                    request_fingerprint: send.origin.fingerprint,
                })
            }
            _ => {}
        }
        let host = self
            .bindings
            .host
            .get()
            .and_then(std::sync::Weak::upgrade)
            .filter(|host| !host.is_finished())
            .ok_or_else(TalosError::authorization_denied)?;
        let caller = self
            .store
            .session_scope(&request.caller.session_id)
            .await?
            .ok_or_else(TalosError::authorization_denied)?;
        let auth = self.bindings.session_auth(&caller)?;
        let peer = host
            .execution
            .active_caller_peer(&caller, &request.caller)?;
        let bind = host.local_resources();
        host.execution
            .send_direct(
                &auth,
                None,
                &peer,
                send,
                Arc::new(move |auth, session, _| bind(auth, session)),
            )
            .await
            .map(SessionToolSendResult::Sent)
    }
}

impl WorkerExecution {
    pub(crate) async fn session_send(
        &self,
        auth: &NodeAuth,
        context: AgentContext,
        peer: &str,
        owner: String,
        request: SessionSendRequest,
        bind: QueueResourceBinder,
    ) -> TalosResult<SessionSendResponse> {
        if request.session_id != context.session.session_id
            || context.session.workspace.user_id != owner
            || self
                .authorize_queue(auth, &context.session)?
                .is_some_and(|account| account != owner)
        {
            return Err(TalosError::authorization_denied());
        }
        let store = self
            .execution_store
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let send = PreparedSend::prepare(store, owner, request, None).await?;
        self.send_direct(auth, Some(context), peer, send, bind)
            .await
    }

    async fn send_direct(
        &self,
        auth: &NodeAuth,
        context: Option<AgentContext>,
        peer: &str,
        send: PreparedSend,
        bind: QueueResourceBinder,
    ) -> TalosResult<SessionSendResponse> {
        let store = self
            .execution_store
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let id = &send.origin.target_session_id;
        if self.management_agents.is_some() {
            return Err(TalosError::authorization_denied());
        }
        let response = |turn| SessionSendResponse {
            message_id: send.origin.history.message_id.clone(),
            turn,
        };
        retry(|| async {
            // A duplicate permit failing its commit would signal input failure
            // to the live Turn. Serialize only replays of this one message.
            let _lock = self
                .send_gates
                .for_node(&send.origin.history.message_id)
                .write_owned()
                .await;
            let _policy = self.automation_mutations.read().await;
            send.recheck(store).await?;
            let session = store
                .session_scope(id)
                .await?
                .ok_or_else(TalosError::authorization_denied)?;
            let account = self.authorize_queue(auth, &session)?;
            if account
                .as_ref()
                .is_some_and(|account| account != &send.owner)
            {
                return Err(TalosError::authorization_denied());
            }
            if let Some(turn) = store.accepted_session_input(&send.origin).await? {
                return Ok(response(turn));
            }
            let result: TalosResult<AgentTurnRef> = async {
                let _ownership = self.session_owner().pin(id)?;
                let context = if let Some(client) = &context {
                    client.clone()
                } else if let Some((owner, saved, remote, _)) =
                    self.automation_service()?.store.binding(id).await?
                {
                    if owner != send.owner || remote != account.is_some() {
                        return Err(TalosError::authorization_denied());
                    }
                    saved
                } else {
                    store
                        .session_send_context(id, send.origin.target_generation)
                        .await?
                };
                if context.session.session_id != *id
                    || context.session.agent_id != session.agent_id
                    || context.session.workspace != session.workspace
                    || !matches!(context.tree_identity, SessionTreeIdentity::Primary)
                {
                    return Err(TalosError::authorization_denied());
                }
                let binding = self.automation_binding(auth, context, peer)?;
                if let Some((identity, state)) = store.active_turn_state(id).await? {
                    if state != ActiveTurnState::Running {
                        return Err(TalosError::new(
                            ErrorCode::ActiveTurnRunning,
                            "The target Turn cannot currently accept input.",
                        ));
                    }
                    let input = agent_protocol::completed_agent_user_input(
                        &identity.turn_id,
                        &send.origin.history.message_id,
                        send.input.clone(),
                        chrono::Utc::now().timestamp(),
                    )?;
                    self.admit_input(
                        auth,
                        AgentInputParams {
                            session_input: Some(send.origin.clone()),
                            command: None,
                            agent_id: session.agent_id.clone(),
                            identity: identity.clone(),
                            input,
                        },
                        Some(&binding.peer),
                    )
                    .await??
                    .permit
                    .consume()
                    .await?;
                    Ok(identity)
                } else {
                    let started = self
                        .submit_local_input(
                            auth,
                            &binding,
                            &bind,
                            send.input.clone(),
                            None,
                            LocalInputSource::Session(&send.origin),
                        )
                        .await?;
                    Ok(AgentTurnRef::new(id, started.turn_id))
                }
            }
            .await;
            match result {
                Ok(turn) => Ok(response(turn)),
                Err(error) => {
                    if let Some(turn) = store.accepted_session_input(&send.origin).await? {
                        return Ok(response(turn));
                    }
                    Err(error)
                }
            }
        })
        .await
    }
}

async fn retry<F, Fut, T>(mut send: F) -> TalosResult<T>
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = TalosResult<T>>,
{
    let mut remaining = 3;
    loop {
        match send().await {
            Err(error)
                if remaining > 0
                    && matches!(
                        error.error_code(),
                        ErrorCode::ActiveTurnRunning
                            | ErrorCode::SessionHeld
                            | ErrorCode::Conflict
                            | ErrorCode::Timeout
                            | ErrorCode::ServiceUnavailable
                            | ErrorCode::ResourceNotFound
                    ) =>
            {
                remaining -= 1;
                tokio::time::sleep(Duration::from_secs(5)).await;
            }
            result => return result,
        }
    }
}

#[cfg(test)]
#[tokio::test(start_paused = true)]
async fn transient_errors_get_three_retries_and_permanent_errors_return_immediately() {
    for (code, expected) in [
        (ErrorCode::ActiveTurnRunning, 4),
        (ErrorCode::PermissionDenied, 1),
    ] {
        let mut attempts = 0;
        let start = tokio::time::Instant::now();
        let result: TalosResult<()> = retry(|| {
            attempts += 1;
            std::future::ready(Err(TalosError::new(code, "failed")))
        })
        .await;
        assert!(result.unwrap_err().is_code(code));
        assert_eq!(attempts, expected);
        assert_eq!(start.elapsed(), Duration::from_secs((expected - 1) * 5));
    }
}
