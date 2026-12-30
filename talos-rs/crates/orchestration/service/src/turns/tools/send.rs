//! Direct admission for both trusted Kernel calls and authenticated client requests.
use crate::turns::queue::LocalInputSource;
use crate::turns::{ExecutionCore, QueueResourceBinder, TurnService};
use agent_protocol::{AgentContext, AgentInputParams, SessionInputOrigin};
use sha2::{Digest, Sha256};
use std::{sync::Arc, time::Duration};
use talos_agent_api::ActiveTurnState;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{PrimarySessionState, SqliteExecutionStore};
use talos_types::{
    AgentTurnRef, AgentUserContent, AgentUserInput, SandboxApprovalDecision, SessionHistoryInput,
    SessionMessageAuthor, SessionSendInput, SessionSendRequest, SessionSendResponse,
    SessionToolReadRole, SessionToolSendPolicy, SessionToolSendRequest, SessionToolSendResult,
    SessionTreeIdentity,
};

const MAX_HOPS: u8 = 8;
const MAX_TEXT_BYTES: usize = 32 * 1024;

#[derive(Clone, Copy)]
pub(crate) enum SendTarget {
    Current,
    Idle { generation: u64 },
}

struct PreparedSend {
    owner: String,
    input: AgentUserInput,
    origin: SessionInputOrigin,
    new_target: bool,
}

pub(in crate::turns) fn digest(value: &impl serde::Serialize) -> TalosResult<String> {
    let raw = serde_json::to_vec(value)
        .map_err(|e| TalosError::internal_with_source("Encode Session send.", e))?;
    Ok(format!("{:x}", Sha256::digest(raw)))
}

impl PreparedSend {
    async fn prepare(
        store: &SqliteExecutionStore,
        owner: String,
        request: SessionSendRequest,
        caller: Option<(AgentTurnRef, u64)>,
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
        let target = store.primary_session_state(&session_id, &owner).await?;
        if target.is_none() && caller.is_some() {
            return Err(TalosError::authorization_denied());
        }
        let target_generation = target.as_ref().map_or(0, |state| state.generation);
        let sender = if caller.is_some() {
            SessionMessageAuthor::Agent
        } else {
            SessionMessageAuthor::User
        };
        let mut hops = 0;
        let mut visited = std::collections::BTreeSet::new();
        if let Some((turn, generation)) = &caller {
            visited.insert(turn.session_id.clone());
            for parent in store.session_origins(turn, *generation).await? {
                hops = hops.max(parent.hops);
                visited.extend(parent.visited);
            }
        }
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
                    .primary_session_state(&turn.session_id, &owner)
                    .await?
                    .ok_or_else(TalosError::authorization_denied)?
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
                    } else if visible.role == SessionToolReadRole::User {
                        // A user input has its own lineage. Agent output can depend
                        // on every input in the source Turn.
                        continue;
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
            new_target: target.is_none(),
            input: AgentUserInput {
                content: vec![AgentUserContent::Text { text }],
            },
        })
    }

    async fn recheck(
        &self,
        store: &SqliteExecutionStore,
    ) -> TalosResult<Option<PrimarySessionState>> {
        let origin = &self.origin;
        let target = store
            .primary_session_state(&origin.target_session_id, &self.owner)
            .await?;
        match &target {
            Some(state) if state.generation == origin.target_generation => {}
            None if self.new_target => {}
            _ => return Err(TalosError::authorization_denied()),
        }
        for (turn, generation) in origin.source.iter().chain(origin.caller.iter()) {
            let state = store
                .primary_session_state(&turn.session_id, &self.owner)
                .await?
                .ok_or_else(TalosError::authorization_denied)?;
            if state.generation != *generation
                || (origin.caller.as_ref().is_some_and(|(id, _)| id == turn)
                    && (state.active_turn_id.as_ref() != Some(&turn.turn_id)
                        || state.active_turn_state != Some(ActiveTurnState::Running)))
            {
                return Err(TalosError::authorization_denied());
            }
        }
        Ok(target)
    }
}

impl super::SessionToolControl {
    pub(super) async fn send_local(
        &self,
        request: SessionToolSendRequest,
    ) -> TalosResult<SessionToolSendResult> {
        if request.policy == SessionToolSendPolicy::Deny {
            return Err(TalosError::authorization_denied());
        }
        let caller = super::running_caller(&self.store, &request.caller, &request.user_id).await?;
        let send = PreparedSend::prepare(
            &self.store,
            request.user_id,
            SessionSendRequest {
                client_request_id: request.call_id,
                session_id: request.session_id,
                input: request.input,
            },
            Some((request.caller.turn_ref(), caller.generation)),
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
        let (_lifetime, execution) = self.attachment.active_execution()?;
        let caller = caller.binding;
        let peer = execution
            .core
            .active_caller_peer(&caller, &request.caller)?;
        let bind = execution.core.default_binder();
        execution
            .send_direct(
                None,
                &peer,
                send,
                Arc::new(move |session, _| bind(session)),
                SendTarget::Current,
            )
            .await
            .map(SessionToolSendResult::Sent)
    }
}

impl TurnService {
    pub(crate) async fn session_send_command(
        &self,
        mut context: AgentContext,
        owner: String,
        request: SessionSendRequest,
        destination: SendTarget,
    ) -> TalosResult<SessionSendResponse> {
        let peer = self.core.require_peer_id()?;
        ExecutionCore::validate_coordinator_id(&peer)?;
        context.session = self.core.validate_local_session(context.session, true)?;
        let binder = self.core.default_binder();
        let bind: QueueResourceBinder = Arc::new(move |session, _| binder(session));
        self.session_send_with_context(context, &peer, owner, request, bind, destination)
            .await
    }

    pub(crate) async fn session_send_with_context(
        &self,
        context: AgentContext,
        peer: &str,
        owner: String,
        request: SessionSendRequest,
        bind: QueueResourceBinder,
        destination: SendTarget,
    ) -> TalosResult<SessionSendResponse> {
        if !matches!(context.tree_identity, SessionTreeIdentity::Primary)
            || request.session_id != context.session.session_id
            || context.session.workspace.user_id != owner
        {
            return Err(TalosError::authorization_denied());
        }
        self.core.authorize_queue(&context.session)?;
        let store = self
            .core
            .execution_store
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let send = PreparedSend::prepare(store, owner, request, None).await?;
        self.send_direct(Some(context), peer, send, bind, destination)
            .await
    }

    // A claimed Session keeps its original workspace namespace. Sharing that
    // namespace alone does not prove the product Sessions have the same owner.
    async fn tool_send_owner(&self, id: &str, namespace: &str) -> TalosResult<String> {
        let Some(record) = self.sessions.load_binding(id).await? else {
            // Execution-only Sessions have no separate product identity.
            return Ok(namespace.to_owned());
        };
        if record.session_kind != talos_types::SessionKind::Standard
            || record.tree_root_session_id.is_some()
            || self.sessions.workspace_user_id(&record).await? != namespace
        {
            return Err(TalosError::authorization_denied());
        }
        Ok(record.user_id)
    }

    async fn send_direct(
        &self,
        context: Option<AgentContext>,
        peer: &str,
        send: PreparedSend,
        bind: QueueResourceBinder,
        destination: SendTarget,
    ) -> TalosResult<SessionSendResponse> {
        let store = self
            .core
            .execution_store
            .as_ref()
            .ok_or_else(TalosError::authorization_denied)?;
        let id = &send.origin.target_session_id;
        if self.core.is_management_only() {
            return Err(TalosError::authorization_denied());
        }
        let response = |turn| SessionSendResponse {
            message_id: send.origin.history.message_id.clone(),
            turn,
        };
        let attempt = || async {
            // A duplicate permit failing its commit would signal input failure
            // to the live Turn. Serialize only replays of this one message.
            let lock = self
                .send_gates
                .for_key(&send.origin.history.message_id)
                .write_owned()
                .await;
            let target = send.recheck(store).await?;
            let session = target
                .as_ref()
                .map(|state| &state.binding)
                .or_else(|| context.as_ref().map(|client| &client.session))
                .ok_or_else(TalosError::authorization_denied)?;
            self.core.authorize_queue(session)?;
            let product_owner = if send.origin.caller.is_some() {
                let owner = self.tool_send_owner(id, &send.owner).await?;
                for (turn, _) in send.origin.caller.iter().chain(&send.origin.source) {
                    if self.tool_send_owner(&turn.session_id, &send.owner).await? != owner {
                        return Err(TalosError::authorization_denied());
                    }
                }
                Some(owner)
            } else {
                None
            };
            if let Some(turn) = store.accepted_session_input(&send.origin).await? {
                return Ok(response(turn));
            }
            // An idle confirmation cannot authorize steering a newly running Turn.
            if let SendTarget::Idle { generation } = destination {
                if send.origin.target_generation != generation
                    || target
                        .as_ref()
                        .is_none_or(|state| state.active_turn_id.is_some())
                {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Main Session changed. Review the decision again.",
                    ));
                }
            }
            let ownership = self.core.pin_session(id)?;
            let context = if let Some(client) = &context {
                client.clone()
            } else if let Some(record) = self.sessions.load_record(id).await? {
                if product_owner.as_deref() != Some(record.user_id.as_str())
                    || record.tree_root_session_id.is_some()
                {
                    return Err(TalosError::authorization_denied());
                }
                let mut prepared = self
                    .sessions
                    .build_prepared_agent_context(&record, AgentTurnRef::new(id, ""), None)
                    .await?;
                prepared.session = self.core.validate_local_session(prepared.session, true)?;
                prepared
            } else {
                store
                    .session_send_context(id, send.origin.target_generation)
                    .await?
            };
            if context.session.session_id != *id
                || context.session.provider_kind != session.provider_kind
                || context.session.bound_agent_id != session.bound_agent_id
                || context.session.workspace != session.workspace
                || !matches!(context.tree_identity, SessionTreeIdentity::Primary)
            {
                return Err(TalosError::authorization_denied());
            }
            let binding = self.core.reuse_or_bind_session(context, peer)?;
            if target.as_ref().is_some_and(|state| {
                state.active_turn_id.is_some()
                    && state.active_turn_state != Some(ActiveTurnState::Running)
            }) {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "The target Turn cannot currently accept input.",
                ));
            }
            // Shield one admission through permit consumption. The retry timer
            // stays in the request, so cancellation cannot schedule another send.
            let execution = self.clone();
            let bind = bind.clone();
            let origin = send.origin.clone();
            let input = send.input.clone();
            let target_provider = session.provider_kind;
            let target_agent = session.bound_agent_id.clone();
            let result: TalosResult<AgentTurnRef> = tokio::spawn(async move {
                let _guards = (lock, ownership);
                let id = &origin.target_session_id;
                if let Some(turn_id) = target.and_then(|state| state.active_turn_id) {
                    let identity = AgentTurnRef::new(id, turn_id);
                    let input = agent_protocol::completed_agent_user_input(
                        &identity.turn_id,
                        &origin.history.message_id,
                        input,
                        chrono::Utc::now().timestamp(),
                    )?;
                    execution
                        .execution()
                        .admit_input(
                            AgentInputParams {
                                agent_origin: None,
                                session_input: Some(origin),
                                command: None,
                                provider_kind: target_provider,
                                bound_agent_id: target_agent,
                                identity: identity.clone(),
                                input,
                            },
                            Some(&binding.peer),
                        )
                        .await
                        .flatten()
                        .map_err(|error| {
                            if error.is_code(ErrorCode::ResourceNotFound) {
                                TalosError::new(
                                    ErrorCode::Conflict,
                                    "The target Turn ended during admission.",
                                )
                            } else {
                                error
                            }
                        })?
                        .permit
                        .consume()
                        .await?;
                    Ok(identity)
                } else {
                    let started = execution
                        .execution()
                        .submit_local_input(
                            &binding,
                            &bind,
                            input,
                            None,
                            LocalInputSource::Session(&origin),
                            None,
                        )
                        .await?;
                    Ok(AgentTurnRef::new(id, started.turn_id))
                }
            })
            .await
            .map_err(|error| TalosError::internal_with_source("Session admission failed.", error))
            .flatten();
            match result {
                Ok(turn) => Ok(response(turn)),
                Err(error) => {
                    if let Some(turn) = store.accepted_session_input(&send.origin).await? {
                        return Ok(response(turn));
                    }
                    Err(error)
                }
            }
        };
        let mut remaining = match destination {
            SendTarget::Current => 3,
            SendTarget::Idle { .. } => 0,
        };
        loop {
            match attempt().await {
                Err(error)
                    if remaining > 0
                        && matches!(
                            error.error_code(),
                            ErrorCode::ActiveTurnRunning
                                | ErrorCode::SessionHeld
                                | ErrorCode::Conflict
                                | ErrorCode::Timeout
                                | ErrorCode::ServiceUnavailable
                        ) =>
                {
                    remaining -= 1;
                    tokio::time::sleep(Duration::from_secs(5)).await;
                }
                result => return result,
            }
        }
    }
}

#[cfg(test)]
#[path = "send_tests.rs"]
mod tests;
