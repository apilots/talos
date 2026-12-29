//! Owner-controlled direct children. Delegated Agent tools never authorize these actions.
use crate::{Actor, TalosService};
use agent_protocol::{AgentCommandIdentity, AgentSessionContext};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use talos_agent_api::{AgentInterruptOutcome, AgentMessageBlockContent, AgentRunResult};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentPath, AgentProviderKind, AgentTurnRef, AgentUserContent, AgentUserInput,
    IdempotentCommand, SessionHistoryRequest, SessionHistorySort, SessionKind,
    SessionSideChatRequest, SessionSideChatResponse as Reply, SessionSubagentsRequest,
    SessionTreeIdentity, SideChatAction, SideChatInfo,
};

use super::{queue::LocalInputSource, tools::visible_message};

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
                    let SessionTreeIdentity::Side { title, .. } =
                        self.side_identity(&scope, &record.id, generation).await?
                    else {
                        return Err(TalosError::authorization_denied());
                    };
                    data.push(SideChatInfo {
                        model_selection: record
                            .conf
                            .model_selection
                            .ok_or_else(TalosError::authorization_denied)?,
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
                validate_side_input(&client_request_id, &text)?;
                self.side_identity(&scope, &side_id, generation).await?;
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
                self.side_identity(&scope, &turn.session_id, generation)
                    .await?;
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
                client_request_id,
                text,
            } => {
                validate_side_input(&client_request_id, &text)?;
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
                // Keep receipts for earlier requests without a model override valid.
                let mut digest = Sha256::new();
                if let Some(selection) = &model_selection {
                    digest.update([2]);
                    digest.update(serde_json::to_vec(selection).map_err(|e| {
                        TalosError::internal_with_source("Encode Side model selection", e)
                    })?);
                }
                let command = AgentCommandIdentity {
                    command: IdempotentCommand::TurnSubmission,
                    idempotency_key: format!("side:{client_request_id}"),
                    request_id: client_request_id,
                    request_hash: format!(
                        "{:x}",
                        digest
                            .chain_update([u8::from(side_id.is_some())])
                            .chain_update(text.as_bytes())
                            .finalize()
                    ),
                };
                let mut existing = store.tree_identity(&child_id).await?;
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
                let (parent, progress, can_report) =
                    self.side_progress(actor, id, generation).await?;
                let mut context = self
                    .sessions
                    .build_prepared_agent_context(&root, parent.clone(), None)
                    .await?;
                context.session = child;
                context.history_cursor = None;
                context.permission_mode = Some(talos_types::UserPermissionMode::AskForApproval);
                context.tree_identity = if let SessionTreeIdentity::Side {
                    path,
                    progress: snapshot,
                    can_report: allowed,
                    ..
                } = &mut existing
                {
                    *snapshot = progress;
                    *allowed = can_report;
                    self.access
                        .load_observation_binding(actor, &child_id)
                        .await?;
                    if model_selection.is_none() {
                        // Admission updates the execution tree, not the initial product projection.
                        context.model_selection = store
                            .filtered_children(
                                &scope,
                                id,
                                Some(path),
                                Some(1),
                                talos_store::ChildFilter::CurrentSideChats,
                            )
                            .await?
                            .pop()
                            .filter(|(child, _)| child.subagent.session_id == child_id)
                            .and_then(|(child, _)| child.model_selection)
                            .ok_or_else(TalosError::authorization_denied)?;
                    }
                    existing
                } else {
                    SessionTreeIdentity::Side {
                        parent,
                        tree_root_session_id: id.clone(),
                        path: AgentPath::root().join(&format!("side_{}", created_id.simple()))?,
                        generation,
                        title: text.trim().chars().take(64).collect(),
                        progress,
                        can_report,
                    }
                };
                if let Some(selection) = model_selection {
                    let catalog = self.sessions.session_model_catalog(&root).await?;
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
                        AgentUserInput {
                            content: vec![AgentUserContent::Text { text }],
                        },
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

    async fn side_identity(
        &self,
        scope: &AgentSessionContext,
        id: &str,
        current: u64,
    ) -> TalosResult<SessionTreeIdentity> {
        let store = self.turns.core.execution_store()?;
        let identity = store.tree_identity(id).await?;
        check_side(scope, &identity, current)?;
        Ok(identity)
    }

    async fn side_accepted(&self, turn: AgentTurnRef) -> TalosResult<Reply> {
        self.turns.delivery_binding(&turn.session_id).await?;
        Ok(Reply::Accepted { turn })
    }

    async fn side_progress(
        &self,
        actor: &Actor,
        id: &str,
        generation: u64,
    ) -> TalosResult<(AgentTurnRef, String, bool)> {
        for _ in 0..3 {
            let live = self.get_active_turn(actor, id).await?;
            let history = self
                .get_session_history(
                    actor,
                    SessionHistoryRequest {
                        session_id: id.to_owned(),
                        passive: false,
                        sort: Some(SessionHistorySort::Desc),
                        cursor: None,
                        limit: Some(4),
                    },
                )
                .await?;
            if live.history_generation != Some(generation)
                || history.history_generation != Some(generation)
            {
                return Err(no_parent());
            }
            let latest = history.data.iter().max_by_key(|t| t.completed_event_seq);
            if live.last_completed_event_seq != latest.map_or(0, |t| t.completed_event_seq) {
                continue;
            }
            let parent = live
                .active_turn
                .as_ref()
                .map(|a| &a.active_turn.identity)
                .or_else(|| latest.map(|t| &t.identity))
                .ok_or_else(no_parent)?
                .clone();
            let state = live.active_turn.as_ref().map(|a| {
                if a.pending_input.is_some() {
                    talos_agent_api::ActiveTurnState::WaitingForInput
                } else {
                    a.active_turn.state
                }
            });
            let can_report = state == Some(talos_agent_api::ActiveTurnState::Running);
            let state = state.map_or_else(|| "idle".to_owned(), |state| format!("{state:?}"));
            let mut lines = Vec::new();
            let mut remaining = talos_tools::tools::session::MAX_SESSION_RESULT_BYTES - 256;
            let mut truncated = history.next_cursor.is_some();
            let mut turns = history.data.iter().collect::<Vec<_>>();
            turns.sort_by_key(|t| std::cmp::Reverse(t.completed_event_seq));
            let recent = live
                .active_turn
                .iter()
                .map(|a| (&a.active_turn.identity, &a.messages))
                .chain(turns.into_iter().map(|t| {
                    (
                        &t.identity,
                        match &t.result {
                            AgentRunResult::Completed(r) => &r.messages,
                            AgentRunResult::Failed(r) => &r.messages,
                        },
                    )
                }));
            'recent: for (turn, messages) in recent {
                for message in messages.iter().rev() {
                    for block in message.blocks.iter().rev() {
                        let line = match &block.content {
                            AgentMessageBlockContent::ToolCall(call) => {
                                format!("Tool started: {}", call.name)
                            }
                            AgentMessageBlockContent::ToolResult(result) => format!(
                                "Tool {}: {}",
                                if result.is_error {
                                    "failed"
                                } else {
                                    "completed"
                                },
                                result.tool_name
                            ),
                            _ => continue,
                        };
                        if line.len() + 1 > remaining {
                            truncated = true;
                            break 'recent;
                        }
                        remaining -= line.len() + 1;
                        lines.push(line);
                    }
                    if let Some(item) = visible_message(turn, message) {
                        let mut line = format!("{:?}: {}", item.role, item.text);
                        if line.len() + 1 > remaining {
                            line.truncate(line.floor_char_boundary(remaining.saturating_sub(1)));
                            lines.push(line);
                            truncated = true;
                            break 'recent;
                        }
                        remaining -= line.len() + 1;
                        lines.push(line);
                    }
                }
            }
            lines.reverse();
            return Ok((
                parent,
                format!(
                    "Snapshot at {}. Current state: {state}. Truncated: {truncated}.\n{}",
                    chrono::Utc::now().to_rfc3339(),
                    lines.join("\n")
                ),
                can_report,
            ));
        }
        Err(TalosError::new(
            ErrorCode::Conflict,
            "Main Session changed during progress read. Try again.",
        ))
    }
}

fn validate_side_input(request_id: &str, text: &str) -> TalosResult<()> {
    if request_id.trim().is_empty()
        || request_id.len() > 256
        || text.trim().is_empty()
        || text.len() > 32 * 1024
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Side chat requires a request ID of 1 to 256 bytes and text of 1 to 32768 bytes.",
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
