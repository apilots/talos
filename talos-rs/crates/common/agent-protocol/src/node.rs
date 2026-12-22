pub use talos_types::{
    CreateNodeRequest, CreatedNode, GetNodeRequest, ListNodesRequest, NodeCredential, NodeHealth,
    NodeInfo, NodeMode, NodePage, NodeStatus, RotateCredentialRequest, UpdateNodeRequest,
};

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Deployment {
    pub agent_id: String,
}
