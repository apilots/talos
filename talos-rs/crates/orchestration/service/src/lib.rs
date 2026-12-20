mod access;
#[cfg(feature = "product")]
mod account;
#[cfg(feature = "product")]
mod agent_node;
#[cfg(feature = "product")]
pub mod automation;
#[cfg(feature = "product")]
mod desktop;
#[cfg(feature = "product")]
mod history;

#[cfg(feature = "product")]
mod model;
#[cfg(feature = "product")]
mod native_jobs;
#[cfg(feature = "product")]
mod profile;
#[cfg(feature = "product")]
mod project;
#[cfg(feature = "product")]
mod service;
#[cfg(feature = "product")]
mod session;
#[cfg(feature = "product")]
mod timeline;
#[cfg(feature = "product")]
pub mod turn;

#[cfg(all(test, feature = "product"))]
mod test_support;

pub use access::Actor;
#[cfg(feature = "product")]
pub use account::AccountService;
#[cfg(feature = "control-plane")]
pub use agent_node::{AgentNodeRevocationHook, AgentNodeService, NodePrincipal};
#[cfg(feature = "product")]
pub use agent_node::{
    CreateNodeRequest, GetNodeRequest, ListNodesRequest, ProductNodeAccess,
    RotateCredentialRequest, UpdateNodeRequest,
};
pub use agent_protocol::managed_files::{FileByteStream, FileContent};
#[cfg(feature = "product")]
pub use desktop::DesktopIngress;
#[cfg(feature = "product")]
pub use history::SessionHistoryService;
#[cfg(feature = "product")]
pub use native_jobs::{
    NativeJobFuture, NativeJobHost, NativeJobPauseUpdate, NativeJobRuntime, ResolvedNativeJobs,
};
#[cfg(feature = "product")]
pub use profile::{ProfileService, ProfileUsageRetention};
#[cfg(feature = "product")]
pub use service::{FileGateway, McpPersonalCallback, ServiceResult, TalosService};
#[cfg(all(feature = "product", test))]
pub(crate) use talos_worker::agent::message_queue::SessionMessageQueueService;
#[cfg(feature = "product")]
pub use timeline::{
    TimelineCursorStatus, TimelineEventService, TimelineEventStream, TimelineSubscribeCommand,
    TimelineSubscription, TimelineSubscriptionCloseReason, TimelineSubscriptionClosed,
    TimelineSubscriptionMessage, TimelineSubscriptionService,
};
#[cfg(feature = "product")]
pub use turn::{
    EmbeddedDeliveryAttribution, EmbeddedDeliveryFuture, EmbeddedSessionDeliveryGuard,
    EmbeddedSessionDeliveryPort,
};

#[cfg(feature = "control-plane")]
mod worker_runtime_settings;
#[cfg(feature = "control-plane")]
pub use worker_runtime_settings::{
    connect_docker_worker_runtime, connect_kubernetes_worker_runtime,
};

#[cfg(feature = "product")]
pub use service::ManagementHost;

#[cfg(feature = "product")]
pub use agent_node::ComputerManagement;

#[cfg(all(test, feature = "product"))]
mod test_worker;

mod worker_trust;
pub use worker_trust::read_worker_trusted_ca;
#[cfg(all(feature = "product", not(feature = "control-plane")))]
#[path = "worker_runtime_unavailable.rs"]
mod worker_runtime_unavailable;
