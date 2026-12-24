//! Talos orchestration service organized into seven core domains and root modules.

mod access;
mod account;
mod agents;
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
mod timeline;
mod turns;
pub mod workspace;

#[cfg(any(test, feature = "test-support"))]
mod test_support;

pub use access::Actor;
pub use account::AccountService;
pub use agent_protocol::managed_files::{FileByteStream, FileContent};
pub use automation::{
    NativeJobFuture, NativeJobHost, NativeJobPauseUpdate, NativeJobRuntime, ResolvedNativeJobs,
};
pub use computer::{
    read_trusted_ca, ComputerManagement, CreateNodeRequest, ExecutionHost, ExecutionManagement,
    ExecutionRuntime, GetNodeRequest, ManagementHost, NodeAccess, RotateCredentialRequest,
    SessionResources,
};
pub use desktop::DesktopIngress;
pub use file::FileGateway;
pub use plugins::McpPersonalCallback;
pub use profile::ProfileUsageRetention;
pub use service::{ServiceResult, TalosService};
pub use timeline::{
    TimelineCursorStatus, TimelineEventService, TimelineEventStream, TimelineSubscribeCommand,
    TimelineSubscription, TimelineSubscriptionCloseReason, TimelineSubscriptionClosed,
    TimelineSubscriptionMessage, TimelineSubscriptionService,
};
pub use turns::{ExecutionCapabilities, LocalResourceBinder};

#[cfg(test)]
pub(crate) use turns::SessionMessageQueueService;

pub use talos_browser::run_stdio as run_browser_mcp;
