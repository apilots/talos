//! Shared Agent execution and node domain contracts.
//!
//! The existing product messages and events remain in `talos-agent-api`.

#[doc(hidden)]
pub mod generated_pb_codecs {
    include!(concat!(env!("OUT_DIR"), "/generated_pb_codecs.rs"));
}
include!(concat!(env!("OUT_DIR"), "/generated_rpc_routes.rs"));

pub use agent_pb::{
    AgentPresentation, AgentPresentationRequest, AgentPresentationResult, CatalogBinding,
    CatalogEntry, CatalogPage, CatalogQuery, CommandReplay, CommandReplayRequest, HandoffBatch,
    HandoffReceipt, PendingEffect, ProjectDetails, ProjectDetailsList, ProjectKey,
    ProjectListQuery, ProjectRename, SessionDisplay, SessionDisplayPage, SessionDisplayQuery,
    SessionDisplayRequest, SessionDisplayRow, SessionListKey, SessionSettings, SessionStatistics,
    SessionTimeline, SessionTimelineRequest, TimelineEntry, WorkerProfileRequest,
    WorkerProfileResponse, WorkerProfileRetentionRequest, WorkerProfileRetentionResponse,
};
mod automation;
pub use automation::*;
mod queue;
pub use queue::{QueueCommand, QueueReply};
mod child_session;
pub mod managed_files;
pub use child_session::{ChildPage, ChildSession};
mod agent_message;
pub use agent_message::{
    completed_agent_user_input, completed_user_action_message, validate_active_turn_input,
    validate_user_input,
};
pub mod automation_pb;
mod capability;
mod checkpoint;
pub mod connection_pb;
mod context;
pub mod desktop_pb;
mod reducer;
mod session_title;
pub mod session_title_pb;
pub use session_title::{
    AgentSessionTitleMode, AgentSessionTitleOutcome, AgentSessionTitleParams,
    AgentSessionTitleResult,
};
mod dream;
pub mod dream_pb;
pub use dream::{DreamMemoryCursor, DreamMemoryFormation, DreamMemoryParams, DreamMemoryResult};
mod environment;
mod environment_browser_pb;
mod environment_config_pb;
mod environment_oauth;
mod environment_oauth_pb;
pub mod environment_pb;
mod environment_plugin_changes;
mod environment_plugin_changes_pb;
#[cfg(test)]
mod environment_plugins_pb_tests;
pub mod error_pb;
pub mod harness_pb;
pub mod memory_pb;
mod node;
pub mod node_pb;
mod port;
pub mod resources_pb;
mod run;

pub type AgentResult<T> = talos_error::TalosResult<T>;

pub use capability::{
    worker_capability, AgentCapabilities, AgentUserActionKind, AgentUserContentKind,
};
pub use checkpoint::AgentRunCheckpoint;
pub use context::{AgentContext, AgentSessionContext};
pub use node::{
    heartbeat_is_recent, CreateNodeRequest, CreatedNode, Deployment, GetNodeRequest,
    HeartbeatParams, HeartbeatResult, LeaseValidity, ListNodesRequest, NodeAuth, NodeCredential,
    NodeHealth, NodeInfo, NodeMode, NodePage, NodeRequest, NodeStatus, RegisterParams,
    Registration, RegistrationAdmission, RotateCredentialRequest, UpdateNodeRequest,
};
pub use port::{AgentFuture, AgentHarness};
pub use reducer::AgentEventReducer;
pub use run::{
    AgentAdmission, AgentAdmissionPermit, AgentAdmissionUnconfirmed, AgentCommandIdentity,
    AgentInputParams, AgentInterruptParams, AgentProgressEventReceiver, AgentRunExecution,
    AgentRunIntent, AgentRunParams, AgentRunSettlement, AgentRunSettlementReceiver,
    SessionInputOrigin,
};

#[derive(Debug, Default, Clone)]
pub struct ModelListParams {
    pub agent_id: Option<String>,
    pub provider_kind: Option<talos_types::AgentProviderKind>,
    pub refresh: bool,
}

pub use environment::{valid_environment_context, WorkerEnvironment, WorkerEnvironmentContext};
pub use environment_plugin_changes::{
    WorkerPluginChange, WorkerPluginInstall, WorkerPluginPrepared, WorkerPluginUpdate,
};

pub use environment_oauth::{
    McpAuthenticationCallbackParams, McpAuthenticationStartParams, McpOAuthCallbackOutcome,
    McpOAuthCallbackTarget,
};

mod coordinator_commands;
mod execution_state;
pub use coordinator_commands::{
    ActiveSessionCommand, ActiveSessionCommands, ActiveSessionReply, ActiveSessionTarget,
};
pub mod execution_state_pb;
pub use execution_state::{SessionExecutionState, SessionHistoryCursor};

mod execution_events;
pub use execution_events::{
    AgentCommittedEvent, AgentExecutionCommand, AgentExecutionPayloadParams,
    AgentExecutionPayloadResult, AgentExecutionPurpose, AgentExecutionSettlement,
    AgentMemoryModelUsage, AgentSessionEventCursor, AgentSessionEventsParams,
    AgentSessionEventsResult, MAX_EXECUTION_CAPTURE_BYTES, MAX_EXECUTION_EVENT_BYTES,
    MAX_EXECUTION_PAGE_BYTES, MAX_EXECUTION_PAGE_EVENTS,
};

pub mod session_fork_pb;
pub use session_fork_pb::AgentSessionForkParams;
pub mod execution_events_pb;

mod node_admission;
pub use node_admission::NodeAdmissionGates;

/// Result of the existing managed Worker wake admission policy.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ManagedDispatch {
    Proceed,
    Waking,
    Deferred,
}

pub mod environment_worktree_operation_pb;

pub use environment::{placement_text_blocks, WorktreeUpdateStream};

#[cfg(test)]
#[path = "generated_pb_codecs_tests.rs"]
mod generated_pb_codecs_tests;

mod agent_definitions;
pub use agent_definitions::*;
mod agent_publication;
pub use agent_publication::*;

#[cfg(test)]
mod environment_agents_pb_tests;

mod attachment;
pub use attachment::{AttachmentReader, ResolvedAttachment, TurnFileScope};
mod failure;
pub use failure::AgentRunFailure;
mod desktop_transport;
pub use desktop_transport::DesktopTransport;
mod session_scan_scope;
pub use session_scan_scope::SessionScanScope;
