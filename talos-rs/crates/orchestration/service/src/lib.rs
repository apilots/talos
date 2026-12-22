pub mod coordinator;
pub mod turn_orchestrator;

mod access;
mod account;
mod agent_node;
pub mod automation;
mod desktop;
mod history;

mod model;
mod native_jobs;
mod profile;
mod project;
mod service;
mod session;
mod timeline;
pub mod turn;
pub mod worker;

#[cfg(test)]
mod test_support;

pub use access::Actor;
pub use account::AccountService;
pub use agent_node::{
    CreateNodeRequest, GetNodeRequest, ListNodesRequest, ProductNodeAccess,
    RotateCredentialRequest, UpdateNodeRequest,
};
pub use agent_protocol::managed_files::{FileByteStream, FileContent};
pub use coordinator::{
    AgentCoordinator, AgentSelectionParams, CoordinatorImpl, WorkerHarnessFactory,
};
pub use desktop::DesktopIngress;
pub use history::SessionHistoryService;
pub use native_jobs::{
    NativeJobFuture, NativeJobHost, NativeJobPauseUpdate, NativeJobRuntime, ResolvedNativeJobs,
};
pub use profile::ProfileUsageRetention;
pub use service::{FileGateway, McpPersonalCallback, ServiceResult, TalosService};
pub use timeline::{
    TimelineCursorStatus, TimelineEventService, TimelineEventStream, TimelineSubscribeCommand,
    TimelineSubscription, TimelineSubscriptionCloseReason, TimelineSubscriptionClosed,
    TimelineSubscriptionMessage, TimelineSubscriptionService,
};
pub use turn_orchestrator::create_agent_harness;
#[cfg(any(test, feature = "test-support"))]
pub use turn_orchestrator::test_support as turn_test_support;
#[cfg(test)]
pub(crate) use worker::agent::message_queue::SessionMessageQueueService;

pub use service::ManagementHost;

pub use agent_node::ComputerManagement;

#[cfg(test)]
mod test_worker;

mod worker_trust;
pub use worker_trust::read_worker_trusted_ca;
