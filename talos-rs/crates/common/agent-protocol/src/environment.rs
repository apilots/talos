use crate as agent_protocol;
use crate::{AgentFuture, AgentResult};

macro_rules! submit_signatures {
    (() $($group:tt [$(($method:ident, $($params:ty)?, $result:ty, $($wire:tt)*))*])*) => {
        $($(
            fn $method(
                &self,
                context: WorkerEnvironmentContext,
                $(params: $params,)?
            ) -> AgentFuture<'_, AgentResult<$result>>;
        )*)*
    };
}

pub type WorktreeUpdateStream =
    futures_util::stream::BoxStream<'static, AgentResult<talos_types::WorktreeUpdate>>;

/// Project only plain user text for pre-admission placement. Bound the whole
/// payload independently of how the Worker uses individual blocks.
pub fn placement_text_blocks(message: &talos_agent_api::AgentMessage) -> Vec<String> {
    use talos_agent_api::{AgentMessageBlockContent, AgentUserContent};

    const MAX_TEXT_BYTES: usize = 2048;
    let mut remaining = MAX_TEXT_BYTES;
    let mut blocks = Vec::new();
    for block in &message.blocks {
        let AgentMessageBlockContent::UserContent(AgentUserContent::Text { text }) = &block.content
        else {
            continue;
        };
        if text.is_empty() {
            continue;
        }
        let end = text.floor_char_boundary(remaining);
        blocks.push(text[..end].to_owned());
        remaining -= end;
        if remaining == 0 || end < text.len() {
            break;
        }
    }
    blocks
}

/// Trusted actor and optional saved Workspace binding; never a fabricated Session.
pub use agent_pb::WorkerEnvironmentContext;

pub fn valid_environment_context(context: &WorkerEnvironmentContext) -> bool {
    !context.user_id.trim().is_empty()
        && context
            .workspace_id
            .as_ref()
            .is_none_or(|id| !id.trim().is_empty())
}

/// Node-local environment owner. Clients hide local/direct/outbound transport.
/// Callers authorize the selected node; network adapters additionally verify its lease
/// and actor. Implementations own path validation and I/O, never product persistence.
pub trait WorkerEnvironment: Send + Sync {
    /// Host-only candidates for local registration retirement. Never exposed over RPC.
    fn local_active_session_ids(&self) -> AgentFuture<'_, AgentResult<Vec<String>>> {
        Box::pin(async { Err(talos_error::TalosError::authorization_denied()) })
    }

    /// Read canonical Worker facts using an authorized saved Session identity.
    /// These reads remain available after the executable Agent definition is removed.
    fn read_session_events(
        &self,
        _params: crate::AgentSessionEventsParams,
    ) -> AgentFuture<'_, AgentResult<crate::AgentSessionEventsResult>> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worker execution history is unavailable.",
            ))
        })
    }
    fn read_execution_payload(
        &self,
        _params: crate::AgentExecutionPayloadParams,
    ) -> AgentFuture<'_, AgentResult<crate::AgentExecutionPayloadResult>> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worker execution payloads are unavailable.",
            ))
        })
    }
    fn read_session_execution_state(
        &self,
        _session: crate::AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<crate::SessionExecutionState>>> {
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worker execution state is unavailable.",
            ))
        })
    }

    // Inventory reads observe earlier definition writes on the same Connect stream,
    // including writes whose replies were lost.
    for_each_submit_rpc!(submit_signatures);

    /// Direct Managers consume the caller's stream. Network adapters use bounded chunks.
    fn upload_file_stream(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::FileUploadRequest,
        body: crate::managed_files::FileByteStream,
    ) -> AgentFuture<'_, AgentResult<talos_types::FileUploadResponse>> {
        Box::pin(crate::managed_files::upload(self, context, request, body))
    }

    fn read_file_content(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::FileReadRequest,
        max_bytes: u64,
    ) -> AgentFuture<'_, AgentResult<crate::managed_files::FileContent>> {
        Box::pin(async move {
            crate::managed_files::read_content(self, context, &request.file_id, max_bytes).await
        })
    }

    fn worktree(
        &self,
        context: WorkerEnvironmentContext,
        request: talos_types::WorktreeRequest,
    ) -> AgentFuture<'_, AgentResult<WorktreeUpdateStream>> {
        let _ = (context, request);
        Box::pin(async {
            Err(talos_error::TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "Worker worktree operations are unavailable.",
            ))
        })
    }
}
