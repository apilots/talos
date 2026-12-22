use agent_protocol::{NodeHealth, NodeMode, NodeStatus};

/// Database record confined to the Store/Service boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRecord {
    pub node_type: Option<talos_types::NodeType>,
    pub system_info: Option<talos_types::NodeSystemInfo>,
    pub node_id: String,
    pub owner_user_id: Option<String>,
    pub display_name: String,
    pub mode: NodeMode,
    pub status: NodeStatus,
    pub created_at: i64,
    pub updated_at: i64,
}

pub enum NodeListScope {
    All,
    Owner {
        user_id: String,
        include_embedded: bool,
    },
    Embedded,
}

pub struct ListNodesParams {
    pub exclude_node_id: Option<String>,
    pub scope: NodeListScope,
    pub query: Option<String>,
    pub cursor: Option<String>,
    pub limit: u32,
}

pub struct NodePageRecord {
    pub data: Vec<NodeRecord>,
    pub next_cursor: Option<String>,
    pub total: u64,
}

pub struct RenameNodeParams {
    pub node_id: String,
    pub display_name: String,
    pub now_at: i64,
}

pub struct SetNodeStatusParams {
    pub node_id: String,
    pub status: NodeStatus,
    pub now_at: i64,
}

impl NodeRecord {
    /// Project public directory metadata for the node.
    pub fn into_info(self) -> talos_types::NodeInfo {
        talos_types::NodeInfo {
            system_info: self.system_info,
            node_id: self.node_id,
            display_name: self.display_name,
            mode: self.mode,
            endpoint: None,
            status: self.status,
            health: NodeHealth::Unknown,
            lease_expires_at: None,
            last_heartbeat_at: None,
            created_at: self.created_at,
            updated_at: self.updated_at,
            owner_user_id: self.owner_user_id,
            available: self.mode == NodeMode::Embedded && self.status == NodeStatus::Enabled,
            credential_expires_at: None,
        }
    }
}
