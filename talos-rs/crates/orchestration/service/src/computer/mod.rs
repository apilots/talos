//! Computer access, local environment, execution runtime, startup, and TLS trust.
mod environment;
mod history;
pub(crate) mod host;
pub(crate) mod local_environment;
mod management;
mod management_host;
mod manager;
mod metrics;
mod node_access;
pub(crate) mod runtime;
mod startup;
mod tls_trust;

pub use host::ExecutionHost;
pub use management::ComputerManagement;
pub use management_host::ManagementHost;
pub use manager::Manager;
pub use node_access::NodeAccess;
pub use runtime::{ExecutionRuntime, LlmProviderFactory, SessionResources};
pub use startup::ExecutionManagement;
pub(crate) use startup::ExecutionStartup;
pub use talos_types::{CreateNodeRequest, GetNodeRequest, RotateCredentialRequest};
pub use tls_trust::read_trusted_ca;
