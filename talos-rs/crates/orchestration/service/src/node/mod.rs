//! Product access uses local capabilities or single-node storage.
mod computer_management;
mod node_access;
pub use agent_protocol::{
    CreateNodeRequest, GetNodeRequest, ListNodesRequest, RotateCredentialRequest, UpdateNodeRequest,
};
pub use computer_management::ComputerManagement;
pub use node_access::NodeAccess;
