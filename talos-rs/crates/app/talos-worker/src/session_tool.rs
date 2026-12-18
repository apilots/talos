//! Bind the Kernel `session` Tool directly to its Worker-local execution Store owner.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use talos_agent_store::{
    WorkerExecutionStore, WorkerSessionListQuery, WorkerSessionPageCursor, WorkerSessionScope,
};
use talos_error::{ErrorCode, TalosError, TalosResult};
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

pub(crate) struct WorkerSessionToolControl {
    pub(crate) store: Arc<WorkerExecutionStore>,
    pub(crate) config: Arc<std::sync::RwLock<talos_config::Config>>,
    pub(crate) drain: Arc<crate::session_delivery_drain::SessionDeliveryDrainState>,
}

#[cfg(test)]
impl WorkerSessionToolControl {
    pub(crate) fn for_test(store: Arc<WorkerExecutionStore>) -> Self {
        Self {
            store,
            config: Arc::new(std::sync::RwLock::new(talos_config::Config::default())),
            drain: Arc::new(crate::session_delivery_drain::SessionDeliveryDrainState::default()),
        }
    }
}

impl SessionControl for WorkerSessionToolControl {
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

async fn caller_generation(
    store: &WorkerExecutionStore,
    caller: &talos_types::AgentCaller,
    user_id: &str,
) -> TalosResult<u64> {
    if caller.session_id.trim().is_empty()
        || caller.turn_id.trim().is_empty()
        || caller.agent_id.trim().is_empty()
        || user_id.trim().is_empty()
    {
        return Err(TalosError::authorization_denied());
    }
    let info = store
        .caller_session_info(&caller.session_id)
        .await?
        .ok_or_else(TalosError::authorization_denied)?;
    if info.retired
        || info.active_turn_id.as_deref() != Some(caller.turn_id.as_str())
        || info.binding.session_id != caller.session_id
        || info.binding.workspace.user_id != user_id
        || info.binding.agent_id != caller.agent_id
    {
        return Err(TalosError::authorization_denied());
    }
    Ok(info.generation)
}

async fn list_sessions(
    store: &WorkerExecutionStore,
    request: SessionToolListRequest,
) -> TalosResult<SessionToolListResult> {
    if request
        .requested_project_id
        .as_deref()
        .is_some_and(|id| id.trim().is_empty())
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Session list projectId cannot be empty.",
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

    let caller_generation = caller_generation(store, &request.caller, &request.user_id).await?;
    let scope_hash = compute_scope_hash(
        &request.user_id,
        request.requested_project_id.as_deref(),
        &request.caller.session_id,
        caller_generation,
    )?;

    let after = request
        .cursor
        .as_deref()
        .map(|raw| decode_cursor(raw, &scope_hash))
        .transpose()?;

    let page = store
        .list_primary_sessions(&WorkerSessionListQuery {
            scope: WorkerSessionScope {
                user_id: request.user_id,
                project_id: request.requested_project_id,
            },
            after,
            limit,
        })
        .await?;

    let mut data = Vec::with_capacity(page.entries.len());
    let mut next_cursor = None;
    for (index, entry) in page.entries.iter().enumerate() {
        let has_more_after = (index + 1 < page.entries.len()) || page.has_more;
        let candidate_cursor = if has_more_after {
            Some(encode_cursor(
                &scope_hash,
                entry.last_activity,
                &entry.session_id,
            )?)
        } else {
            None
        };
        data.push(SessionToolListItem {
            session_id: entry.session_id.clone(),
            has_active_turn: entry.has_active_turn,
        });
        if !fits_budget(&data, candidate_cursor.as_deref(), request.max_output_bytes)? {
            data.pop();
            if data.is_empty() {
                return Err(TalosError::new(
                    ErrorCode::ToolExecutionFailed,
                    "Session list entry exceeds the tool output budget.",
                ));
            }
            break;
        }
        next_cursor = candidate_cursor;
    }

    Ok(SessionToolListResult { data, next_cursor })
}

fn fits_budget(
    data: &[SessionToolListItem],
    next_cursor: Option<&str>,
    max_output_bytes: usize,
) -> TalosResult<bool> {
    let candidate = SessionToolListResult {
        data: data.to_vec(),
        next_cursor: next_cursor.map(str::to_owned),
    };
    result_fits(&candidate, max_output_bytes)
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
    user_id: &str,
    requested_project_id: Option<&str>,
    caller_session_id: &str,
    caller_generation: u64,
) -> TalosResult<String> {
    let encoded = serde_json::to_vec(&(
        "session-list-cursor-v1",
        user_id,
        requested_project_id,
        caller_session_id,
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

fn decode_cursor(raw: &str, expected_scope_hash: &str) -> TalosResult<WorkerSessionPageCursor> {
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
    Ok(WorkerSessionPageCursor {
        last_activity: payload.last_activity,
        session_id: payload.session_id,
    })
}

#[cfg(test)]
#[path = "session_tool_tests.rs"]
mod tests;
