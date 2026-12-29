//! Owner-controlled direct children. Delegated Agent tools never authorize these actions.
use crate::{Actor, TalosService};
use agent_protocol::{AgentCommandIdentity, AgentSessionContext};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use talos_agent_api::AgentInterruptOutcome;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentPath, AgentProviderKind, AgentTurnRef, AgentUserContent, IdempotentCommand, SessionKind,
    SessionSideChatRequest, SessionSideChatResponse as Reply, SessionSubagentsRequest,
    SessionTreeIdentity, SideChatAction, SideChatInfo,
};

use super::queue::LocalInputSource;

mod progress;

impl TalosService {
    pub async fn session_side_chat(
        &self,
        actor: &Actor,
        request: SessionSideChatRequest,
    ) -> TalosResult<Reply> {
        if actor.user_id.trim().is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let id = &request.session_id;
        self.access
            .ensure_local_access(actor, talos_types::LOCAL_COMPUTER_ID)
            .await?;
        self.access.load_session_binding(actor, id).await?;
        let _owner = self.turns.pin_session(id)?;
        let _gate = self
            .execution_gate
            .for_key(talos_types::LOCAL_COMPUTER_ID)
            .read_owned()
            .await;
        let binding = self.access.load_session_binding(actor, id).await?;
        self.sessions.ensure_execution_supported(id).await?;
        let root = self.sessions.resolve_settings(binding).await?;
        if root.session_kind != SessionKind::Standard
            || root.provider_kind != AgentProviderKind::Kernel
            || root.bound_agent_id.is_some()
            || root.user_id != actor.user_id
        {
            return Err(TalosError::authorization_denied());
        }
        let scope = self
            .sessions
            .build_agent_session_context(&root.binding())
            .await?;
        let store = self.turns.core.execution_store()?;
        store.check_tree_owner(&scope, None).await?;
        let generation = store
            .history_generation(&scope)
            .await?
            .ok_or_else(no_parent)?;
        match request.action {
            SideChatAction::List { cursor } => {
                let page = self
                    .sessions
                    .subagent_page(
                        &scope,
                        SessionSubagentsRequest {
                            session_id: id.clone(),
                            cursor,
                            limit: Some(32),
                        },
                        talos_store::ChildFilter::CurrentSideChats,
                    )
                    .await?;
                let (page, records) = self
                    .sessions
                    .project_child_page(&root, &scope, page)
                    .await?;
                let mut data = Vec::with_capacity(page.data.len());
                for (item, (record, _)) in page.data.into_iter().zip(records) {
                    let context = self.side_context(&scope, &record.id, generation).await?;
                    let SessionTreeIdentity::Side { title, .. } = context.tree_identity else {
                        return Err(TalosError::authorization_denied());
                    };
                    data.push(SideChatInfo {
                        effective_mode: context
                            .permission_mode
                            .ok_or_else(TalosError::authorization_denied)?,
                        model_selection: context.model_selection,
                        session_id: record.id,
                        title,
                        status: item.status,
                        last_activity: record.last_activity,
                    });
                }
                Ok(Reply::List {
                    data,
                    next_cursor: page.next_cursor,
                })
            }
            SideChatAction::StartMain {
                side_id,
                client_request_id,
                text,
            } => {
                validate_request_id(&client_request_id)?;
                if text.trim().is_empty() || text.len() > 32 * 1024 {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Invalid message to the main Session.",
                    ));
                }
                check_side(&scope, &store.tree_identity(&side_id).await?, generation)?;
                self.access
                    .load_observation_binding(actor, &side_id)
                    .await?;
                let request = talos_types::SessionSendRequest {
                    session_id: root.id.clone(),
                    client_request_id: format!("side-share:{side_id}:{client_request_id}"),
                    input: talos_types::SessionSendInput::Text { text },
                };
                let reply = self
                    .turns
                    .session_send(
                        &root,
                        request,
                        super::tools::send::SendTarget::Idle { generation },
                    )
                    .await?;
                self.turns.observe_execution(&root, u64::MAX);
                Ok(Reply::Shared { turn: reply.turn })
            }
            SideChatAction::Stop { turn } => {
                let identity = store.tree_identity(&turn.session_id).await?;
                check_side(&scope, &identity, generation)?;
                let child = self
                    .access
                    .load_observation_binding(actor, &turn.session_id)
                    .await?;
                let outcome = self
                    .turns
                    .interrupt_canonical_turn(&child, &turn.turn_id)
                    .await?;
                if matches!(outcome, AgentInterruptOutcome::CleanupUnconfirmed { .. }) {
                    return Err(TalosError::new(
                        ErrorCode::RunCleanupUnconfirmed,
                        "Side chat cancellation is unconfirmed.",
                    ));
                }
                Ok(Reply::Stopped)
            }
            SideChatAction::Ask {
                side_id,
                model_selection,
                user_permission_mode,
                client_request_id,
                input,
            } => {
                validate_side_input(&input)?;
                let text = input
                    .content
                    .iter()
                    .find_map(|part| match part {
                        AgentUserContent::Text { text } if !text.trim().is_empty() => {
                            Some(text.trim())
                        }
                        _ => None,
                    })
                    .unwrap_or(talos_types::DEFAULT_SESSION_TITLE);
                validate_request_id(&client_request_id)?;
                let key =
                    serde_json::to_vec(&(&actor.user_id, id, &client_request_id)).map_err(|e| {
                        TalosError::internal_with_source("Encode Side chat identity", e)
                    })?;
                let hash = Sha256::digest(key);
                let created_id = uuid::Builder::from_custom_bytes(
                    hash[..16].try_into().expect("SHA-256 prefix"),
                )
                .into_uuid();
                let child_id = side_id.clone().unwrap_or_else(|| created_id.to_string());
                let _lock = self
                    .turns
                    .send_gates
                    .for_key(&format!("side:{child_id}"))
                    .write_owned()
                    .await;
                let child = AgentSessionContext {
                    session_id: child_id.clone(),
                    ..scope.clone()
                };
                let body =
                    serde_json::to_vec(&(&side_id, &input, &model_selection, user_permission_mode))
                        .map_err(|e| TalosError::internal_with_source("Encode Side request", e))?;
                let command = AgentCommandIdentity {
                    command: IdempotentCommand::TurnSubmission,
                    idempotency_key: format!("side:{client_request_id}"),
                    request_id: client_request_id,
                    request_hash: format!("{:x}", Sha256::digest(body)),
                };
                let existing = store.tree_identity(&child_id).await?;
                if side_id.is_some() || !matches!(existing, SessionTreeIdentity::Primary) {
                    check_side(&scope, &existing, generation)?;
                    if let Some(replay) = store.command_replay(&child, &command).await? {
                        return self
                            .side_accepted(AgentTurnRef::new(child_id, replay.turn_id))
                            .await;
                    }
                    if side_id.is_none() {
                        return Err(TalosError::new(
                            ErrorCode::IdempotencyConflict,
                            "Side chat already exists.",
                        ));
                    }
                    if store.active_turn_state(&child_id).await?.is_some() {
                        return Err(TalosError::new(
                            ErrorCode::ActiveTurnRunning,
                            "Side chat already has an active Turn.",
                        ));
                    }
                } else if self.sessions.load_binding(&child_id).await?.is_some()
                    || store.session_scope(&child_id).await?.is_some()
                {
                    return Err(TalosError::authorization_denied());
                }
                let (parent, progress) = self.turns.side_progress(&scope, generation).await?;
                let mut context = self
                    .sessions
                    .build_prepared_agent_context(&root, parent.clone(), None)
                    .await?;
                context.session = child;
                context.history_cursor = None;
                if side_id.is_some() {
                    self.access
                        .load_observation_binding(actor, &child_id)
                        .await?;
                    let saved = self.side_context(&scope, &child_id, generation).await?;
                    context.model_selection = saved.model_selection;
                    context.permission_mode = saved.permission_mode;
                    context.tree_identity = existing;
                    if let SessionTreeIdentity::Side {
                        progress: snapshot, ..
                    } = &mut context.tree_identity
                    {
                        *snapshot = progress;
                    }
                } else {
                    context.tree_identity = SessionTreeIdentity::Side {
                        parent,
                        tree_root_session_id: id.clone(),
                        path: AgentPath::root().join(&format!("side_{}", created_id.simple()))?,
                        generation,
                        title: text.chars().take(64).collect(),
                        progress,
                    };
                }
                let catalog = self.sessions.session_model_catalog(&root).await?;
                if user_permission_mode
                    .is_some_and(|mode| !catalog.permission_modes.contains(&mode))
                {
                    return Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "Unsupported permission mode.",
                    ));
                }
                context.permission_mode = user_permission_mode
                    .or(context.permission_mode)
                    .or(catalog.default_permission_mode);
                if let Some(selection) = model_selection {
                    talos_types::ModelListResponse::resolve_catalog_selection(
                        root.provider_kind,
                        catalog,
                        &selection,
                    )?;
                    context.model_selection = selection;
                }
                let peer = self.turns.core.require_peer_id()?;
                let binding = self.turns.core.bind_session(context, &peer)?;
                let binder: super::QueueResourceBinder = if let Some(host) = &self.turns.attachment
                {
                    let host = host.clone();
                    Arc::new(move |session, _| {
                        let (host, root, child) = (host.clone(), scope.clone(), session.clone());
                        Box::pin(async move { host.bind_side(&root, &child).await })
                    })
                } else {
                    let bind = self.turns.core.default_binder();
                    Arc::new(move |session, _| bind(session))
                };
                let started = self
                    .turns
                    .execution()
                    .submit_local_input(
                        &binding,
                        &binder,
                        input,
                        None,
                        LocalInputSource::Side(command),
                        None,
                    )
                    .await?;
                self.side_accepted(AgentTurnRef::new(child_id, started.turn_id))
                    .await
            }
        }
    }

    // Turn admission persists model and permission together, including on resume.
    pub(super) async fn side_context(
        &self,
        scope: &AgentSessionContext,
        id: &str,
        current: u64,
    ) -> TalosResult<agent_protocol::AgentContext> {
        let store = self.turns.core.execution_store()?;
        let child = AgentSessionContext {
            session_id: id.to_owned(),
            ..scope.clone()
        };
        let generation = store
            .history_generation(&child)
            .await?
            .ok_or_else(no_parent)?;
        let saved = store.session_send_context(id, generation).await?;
        check_side(scope, &saved.tree_identity, current)?;
        Ok(saved)
    }

    async fn side_accepted(&self, turn: AgentTurnRef) -> TalosResult<Reply> {
        self.turns.delivery_binding(&turn.session_id).await?;
        Ok(Reply::Accepted { turn })
    }
}

pub(super) fn validate_side_input(input: &talos_types::AgentUserInput) -> TalosResult<()> {
    // Goal and Loop registration belongs to a root Session.
    if talos_types::explicit_automation_mode(input)?.is_some() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Automation requires a root Session.",
        ));
    }
    super::validate_user_input(input)?;
    if input.content.iter().any(|part| {
        !matches!(
            part,
            AgentUserContent::Text { .. }
                | AgentUserContent::File { .. }
                | AgentUserContent::SkillSelection { .. }
        )
    }) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Unsupported Kernel input.",
        ));
    }
    Ok(())
}

fn validate_request_id(id: &str) -> TalosResult<()> {
    if id.trim().is_empty() || id.len() > 256 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Invalid Side request ID.",
        ));
    }
    Ok(())
}

fn check_side(
    scope: &AgentSessionContext,
    identity: &SessionTreeIdentity,
    current: u64,
) -> TalosResult<()> {
    match identity {
        SessionTreeIdentity::Side {
            tree_root_session_id,
            generation,
            parent,
            path,
            ..
        } if tree_root_session_id == &scope.session_id
            && parent.session_id == scope.session_id
            && *generation == current
            && path.depth() == 1 =>
        {
            Ok(())
        }
        _ => Err(TalosError::authorization_denied()),
    }
}

fn no_parent() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Side chat requires a current main Session Turn.",
    )
}

#[cfg(test)]
#[path = "side_chat_tests.rs"]
mod tests;
