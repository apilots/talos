//! Product access uses local capabilities or single-node storage.
mod computer_management;
mod node_access;
pub use computer_management::ComputerManagement;
pub use node_access::NodeAccess;
pub use talos_types::{CreateNodeRequest, GetNodeRequest, RotateCredentialRequest};
