pub mod agent;
pub mod agent_harness;
pub mod config;
pub mod coordinator;
pub mod execution;
pub mod manager;
pub mod runtime;
pub mod workspace;

mod access;
mod account;
pub mod automation;
mod desktop;
mod history;

mod model;
mod native_jobs;
mod node;
mod profile;
mod project;
mod service;
mod session;
mod timeline;
pub mod turn;

#[cfg(test)]
mod test_support;

pub use access::Actor;
pub use account::AccountService;
#[cfg(test)]
pub(crate) use agent::message_queue::SessionMessageQueueService;
pub use agent_harness::create_agent_harness;
#[cfg(any(test, feature = "test-support"))]
pub use agent_harness::test_support as turn_test_support;
pub use agent_protocol::managed_files::{FileByteStream, FileContent};
pub use coordinator::{
    AgentCoordinator, AgentSelectionParams, Coordinator, HarnessFactory, LocalExecutionBackend,
    LocalExecutionEngine,
};
pub use desktop::DesktopIngress;
pub use history::SessionHistoryService;
pub use native_jobs::{
    NativeJobFuture, NativeJobHost, NativeJobPauseUpdate, NativeJobRuntime, ResolvedNativeJobs,
};
pub use node::{
    ComputerManagement, CreateNodeRequest, GetNodeRequest, NodeAccess, RotateCredentialRequest,
};
pub use profile::ProfileUsageRetention;
pub use service::{FileGateway, McpPersonalCallback, ServiceResult, TalosService};
pub use timeline::{
    TimelineCursorStatus, TimelineEventService, TimelineEventStream, TimelineSubscribeCommand,
    TimelineSubscription, TimelineSubscriptionCloseReason, TimelineSubscriptionClosed,
    TimelineSubscriptionMessage, TimelineSubscriptionService,
};

pub use service::ManagementHost;

#[cfg(test)]
mod test_runtime;

mod tls_trust;
pub use tls_trust::read_trusted_ca;
