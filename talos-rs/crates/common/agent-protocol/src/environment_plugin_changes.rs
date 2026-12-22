use serde::{Deserialize, Serialize};
use talos_types::{PluginInstallRequest, PluginUpdateRequest};

/// Private Worker transport input. Preparation never grants permission to commit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum PluginChange {
    Install(PluginInstallRequest),
    Update(PluginUpdateRequest),
}

/// One-use, process-local candidate reference; never exposed by public Plugin APIs.
#[derive(Debug, Clone)]
pub struct PluginPrepared {
    pub preparation_id: String,
}

#[derive(Debug, Clone)]
pub struct PluginInstall {
    pub request: PluginInstallRequest,
    pub preparation_id: String,
}

#[derive(Debug, Clone)]
pub struct PluginUpdate {
    pub request: PluginUpdateRequest,
    pub preparation_id: String,
}
