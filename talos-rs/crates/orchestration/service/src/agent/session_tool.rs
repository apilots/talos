//! Bind the Kernel `session` Tool directly to its local execution Store owner.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{
    PrimarySessionState, SessionListQuery, SessionPageCursor, SessionScope, SqliteExecutionStore,
};
use talos_tools::tools::session::{
    session_model_envelope_bytes, MAX_SESSION_RESULT_BYTES, MAX_SESSION_SERIALIZED_BYTES,
};
use talos_tools::{SessionControl, SessionListFuture, ToolOutputPayload};
use talos_types::{SessionToolListItem, SessionToolListRequest, SessionToolListResult};

mod read;
pub(crate) mod send;

const DEFAULT_SESSION_LIST_LIMIT: usize = 50;
const MAX_SESSION_LIST_LIMIT: usize = 100;
const CURSOR_VERSION: u8 = 1;

pub(crate) struct SessionToolControl {
    pub(crate) store: Arc<SqliteExecutionStore>,
    pub(crate) bindings: crate::runtime::resource_binding::ResourceBindings,
}

#[cfg(test)]
impl SessionToolControl {
    pub(crate) fn for_test(store: Arc<SqliteExecutionStore>) -> Self {
        Self {
            bindings: crate::runtime::resource_binding::ResourceBindings::new(Arc::new(
                crate::agent::execution_history::ExecutionHistory(store.clone()),
            )),
            store,
        }
    }
}

impl SessionControl for SessionToolControl {
    fn send<'a>(
        &'a self,
        request: talos_types::SessionToolSendRequest,
    ) -> talos_tools::SessionSendFuture<'a> {
        Box::pin(self.send_local(request))
    }

    fn read<'a>(
        &'a self,
        request: talos_types::SessionToolReadRequest,
    ) -> talos_tools::SessionReadFuture<'a> {
        Box::pin(read::read_session(&self.store, request))
    }

    fn list<'a>(&'a self, request: SessionToolListRequest) -> SessionListFuture<'a> {
        Box::pin(async move { list_sessions(&self.store, request).await })
    }
}

#[derive(Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct SessionListCursorPayload {
    v: u8,
    scope_hash: String,
    last_activity: i64,
    session_id: String,
}

async fn running_caller(
    store: &SqliteExecutionStore,
    caller: &talos_types::AgentCaller,
    user_id: &str,
) -> TalosResult<PrimarySessionState> {
    if caller.session_id.trim().is_empty()
        || caller.turn_id.trim().is_empty()
        || caller
            .bound_agent_id
            .as_deref()
            .is_some_and(|id| id.trim().is_empty())
        || user_id.trim().is_empty()
    {
        return Err(TalosError::authorization_denied());
    }
    let info = store
        .primary_session_state(&caller.session_id, user_id)
        .await?
        .ok_or_else(TalosError::authorization_denied)?;
    if info.active_turn_id.as_deref() != Some(caller.turn_id.as_str())
        || info.active_turn_state != Some(talos_agent_api::ActiveTurnState::Running)
        || info.binding.provider_kind != caller.provider_kind
        || info.binding.bound_agent_id != caller.bound_agent_id
    {
        return Err(TalosError::authorization_denied());
    }
    Ok(info)
}

async fn list_sessions(
    store: &SqliteExecutionStore,
    request: SessionToolListRequest,
) -> TalosResult<SessionToolListResult> {
    if request
        .requested_project_id
        .iter()
        .chain(&request.requested_session_id)
        .chain(&request.query)
        .any(|value| value.trim().is_empty())
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session filters cannot be empty.",
        ));
    }
    if request.limit == Some(0) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session list limit must be at least 1.",
        ));
    }
    let limit = request
        .limit
        .unwrap_or(DEFAULT_SESSION_LIST_LIMIT)
        .clamp(1, MAX_SESSION_LIST_LIMIT);

    let caller_generation = running_caller(store, &request.caller, &request.user_id)
        .await?
        .generation;
    let scope_hash = compute_scope_hash(&request, caller_generation)?;

    let after = request
        .cursor
        .as_deref()
        .map(|raw| decode_cursor(raw, &scope_hash))
        .transpose()?;

    let page = store
        .list_primary_sessions(&SessionListQuery {
            scope: SessionScope {
                user_id: request.user_id,
                project_id: request.requested_project_id,
                session_id: request.requested_session_id,
                title: request.query,
            },
            after,
            limit,
        })
        .await?;

    let count = page.entries.len();
    let mut result = SessionToolListResult {
        data: Vec::with_capacity(count),
        next_cursor: None,
    };
    for (index, entry) in page.entries.into_iter().enumerate() {
        let has_more_after = index + 1 < count || page.has_more;
        let candidate_cursor = if has_more_after {
            Some(encode_cursor(
                &scope_hash,
                entry.last_activity,
                &entry.session_id,
            )?)
        } else {
            None
        };
        result.data.push(SessionToolListItem {
            session_id: entry.session_id,
            title: entry.title,
            has_active_turn: entry.has_active_turn,
        });
        let previous = std::mem::replace(&mut result.next_cursor, candidate_cursor);
        if !result_fits(&result, request.max_output_bytes)? {
            result.next_cursor = previous;
            result.data.pop();
            if result.data.is_empty() {
                return Err(TalosError::new(
                    ErrorCode::ToolExecutionFailed,
                    "Session list entry exceeds the tool output budget.",
                ));
            }
            break;
        }
    }
    Ok(result)
}

fn result_fits(candidate: &impl Serialize, max_output_bytes: usize) -> TalosResult<bool> {
    let payload_bytes = serde_json::to_vec(candidate)
        .map_err(|error| TalosError::internal_with_source("Measure Session result.", error))?
        .len();
    if payload_bytes > MAX_SESSION_RESULT_BYTES {
        return Ok(false);
    }
    let payload = ToolOutputPayload::success_json(candidate, "encode session result")?;
    let serialized_bytes = session_model_envelope_bytes(&payload)?;
    Ok(serialized_bytes <= MAX_SESSION_SERIALIZED_BYTES.min(max_output_bytes))
}

fn compute_scope_hash(
    request: &SessionToolListRequest,
    caller_generation: u64,
) -> TalosResult<String> {
    let encoded = serde_json::to_vec(&(
        "session-list-cursor-v2",
        &request.user_id,
        &request.requested_project_id,
        &request.requested_session_id,
        &request.query,
        &request.caller.session_id,
        caller_generation,
    ))
    .map_err(|error| TalosError::internal_with_source("Encode Session cursor scope.", error))?;
    let digest = Sha256::digest(encoded);
    Ok(URL_SAFE_NO_PAD.encode(digest))
}

fn encode_cursor(scope_hash: &str, last_activity: i64, session_id: &str) -> TalosResult<String> {
    let payload = serde_json::to_vec(&SessionListCursorPayload {
        v: CURSOR_VERSION,
        scope_hash: scope_hash.to_owned(),
        last_activity,
        session_id: session_id.to_owned(),
    })
    .map_err(|error| TalosError::internal_with_source("Encode Session list cursor.", error))?;
    Ok(URL_SAFE_NO_PAD.encode(payload))
}

fn decode_cursor(raw: &str, expected_scope_hash: &str) -> TalosResult<SessionPageCursor> {
    let invalid = || {
        TalosError::new(
            ErrorCode::InvalidCursor,
            "Session list cursor is invalid or stale for this scope.",
        )
    };
    if raw.len() > MAX_SESSION_RESULT_BYTES {
        return Err(invalid());
    }
    let bytes = URL_SAFE_NO_PAD.decode(raw).map_err(|_| invalid())?;
    let payload: SessionListCursorPayload =
        serde_json::from_slice(&bytes).map_err(|_| invalid())?;
    if payload.v != CURSOR_VERSION
        || payload.session_id.trim().is_empty()
        || payload.scope_hash != expected_scope_hash
    {
        return Err(invalid());
    }
    Ok(SessionPageCursor {
        last_activity: payload.last_activity,
        session_id: payload.session_id,
    })
}

#[cfg(test)]
#[path = "session_tool_tests.rs"]
mod tests;
