//! Talos orchestration service organized into seven core domains and root modules.

mod access;
mod account;
pub mod agents;
pub mod automation;
pub mod computer;
pub mod config;
mod desktop;
pub mod file;
mod model;
pub mod plugins;
mod profile;
mod project;
mod service;
mod sessions;
pub mod swarm;
mod timeline;
pub mod turns;
pub mod workspace;

#[cfg(any(test, feature = "test-support"))]
pub mod test_support;

pub use access::{local_session_resources, Actor};
pub use account::AccountService;
pub use agent_protocol::managed_files::{FileByteStream, FileContent};
pub use agent_protocol::{DesktopTransport, McpOAuthCallbackOutcome};
pub use automation::{
    NativeJobFuture, NativeJobHost, NativeJobPauseUpdate, NativeJobRuntime, ResolvedNativeJobs,
};
pub use computer::{
    read_trusted_ca, ComputerManagement, CreateNodeRequest, GetNodeRequest, ManagementHost,
    NodeAccess, RotateCredentialRequest,
};
pub use desktop::DesktopIngress;
pub use file::FileGateway;
pub use plugins::{McpCallbackBinding, McpCallbackListener, McpPersonalCallback};
pub use profile::ProfileUsageRetention;
pub use service::{ServiceResult, TalosService};
pub use sessions::{DreamMemoryMaintenance, DreamMemoryMaintenanceReport};
pub use timeline::{
    TimelineCursorStatus, TimelineEventService, TimelineEventStream, TimelineSubscribeCommand,
    TimelineSubscription, TimelineSubscriptionCloseReason, TimelineSubscriptionClosed,
    TimelineSubscriptionMessage, TimelineSubscriptionService,
};
pub use turns::{ExecutionCapabilities, LocalResourceBinder};

#[cfg(test)]
pub(crate) use turns::SessionMessageQueueService;
