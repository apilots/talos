use talos_types::LOCAL_COMPUTER_ID;
use talos_types::{NodeHealth, NodeMode, NodeStatus};

/// Database record confined to the Store/Service boundary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeRecord {
    pub system_info: Option<talos_types::NodeSystemInfo>,
    pub node_id: String,
    pub owner_user_id: Option<String>,
    pub display_name: String,
    pub status: NodeStatus,
    pub created_at: i64,
    pub updated_at: i64,
}

impl NodeRecord {
    pub fn mode(&self) -> NodeMode {
        if self.node_id == LOCAL_COMPUTER_ID && self.owner_user_id.is_none() {
            NodeMode::Local
        } else {
            NodeMode::Remote
        }
    }
}

pub enum NodeListScope {
    All,
    Owner { user_id: String },
    Local,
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
        let mode = self.mode();
        let available = mode == NodeMode::Local && self.status == NodeStatus::Enabled;
        talos_types::NodeInfo {
            system_info: self.system_info,
            node_id: self.node_id,
            display_name: self.display_name,
            mode,
            endpoint: None,
            status: self.status,
            health: NodeHealth::Unknown,
            lease_expires_at: None,
            last_heartbeat_at: None,
            created_at: self.created_at,
            updated_at: self.updated_at,
            owner_user_id: self.owner_user_id,
            available,
            credential_expires_at: None,
        }
    }
}
