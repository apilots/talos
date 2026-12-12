use std::path::PathBuf;

use crate as agent_protocol;
use crate::{AgentFuture, AgentResult};
use talos_types::{ModelListResponse, ProjectStatus, WorkspaceInfoResponse};

macro_rules! environment_signature {
    ($method:ident, $params:ty, $result:ty, $($wire:tt)*) => {
        fn $method(
            &self,
            context: WorkerEnvironmentContext,
            params: $params,
        ) -> AgentFuture<'_, AgentResult<$result>>;
    };
}

macro_rules! submit_signatures {
    (() $($group:tt [$(($($method:tt)*))*])*) => {
        $($(environment_signature!($($method)*);)*)*
    };
}

pub type WorktreeUpdateStream =
    futures_util::stream::BoxStream<'static, AgentResult<talos_types::WorktreeUpdate>>;

/// Trusted actor and optional saved Workspace binding; never a fabricated Session.
pub use agent_pb::WorkerEnvironmentContext;

/// Node-local environment owner. Clients hide local/direct/outbound transport.
/// Callers authorize the selected node; network adapters additionally verify its lease
/// and actor. Implementations own path validation and I/O, never product persistence.
pub trait WorkerEnvironment: Send + Sync {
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
    for_each_standard_environment_rpc!(environment_signature);
    for_each_submit_rpc!(submit_signatures);

    fn workspace_info(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, AgentResult<WorkspaceInfoResponse>>;
    fn list_models(
        &self,
        context: WorkerEnvironmentContext,
    ) -> AgentFuture<'_, AgentResult<ModelListResponse>>;
    fn git_checkout(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, AgentResult<talos_types::GitCheckoutResponse>>;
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
    fn project_status(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, AgentResult<ProjectStatus>>;
    /// Validate existence/access and return the node's canonical absolute directory.
    fn validate_project_directory(
        &self,
        context: WorkerEnvironmentContext,
        directory: PathBuf,
    ) -> AgentFuture<'_, AgentResult<PathBuf>>;
}
