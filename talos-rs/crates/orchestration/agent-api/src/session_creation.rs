use std::path::PathBuf;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_types::{ModelSelection, UserPermissionMode};
use ts_rs::TS;

/// Create an empty product Session using the existing execution and project owners.
/// Omitted optional fields use the same defaults as first-Turn creation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCreateRequest {
    pub node_id: Option<String>,
    pub session_id: String,
    pub model_selection: Option<ModelSelection>,
    pub user_permission_mode: Option<UserPermissionMode>,
    pub project_id: Option<String>,
    #[ts(type = "string | null")]
    pub current_directory: Option<PathBuf>,
}
