//! Product access uses local capabilities or single-node storage.
mod computer_management;
mod product_access;
pub use agent_protocol::{
    CreateNodeRequest, GetNodeRequest, ListNodesRequest, RotateCredentialRequest, UpdateNodeRequest,
};
pub use computer_management::ComputerManagement;
pub use product_access::ProductNodeAccess;
