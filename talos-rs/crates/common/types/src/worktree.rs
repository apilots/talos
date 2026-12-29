//! Execution-owned checkout operations shared by product entrypoints.
use crate::{GitPlacement, SessionWorktreeBinding};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use ts_rs::TS;

/// Execution runtime API also serves programmatic composer placement and Session resolution.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorktreeCommand {
    Read,
    Verify,
    List,
    Unbind,
    Place { placement: GitPlacement },
    Remove { checkout: PathBuf },
}

/// Session and user are supplied by the authenticated entrypoint, never model arguments.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeRequest {
    /// Ephemeral Turn text in source order. Never persisted in operation receipts.
    #[serde(skip)]
    pub turn_text: Vec<String>,
    pub session_id: String,
    pub operation_id: String,
    pub directory: Option<PathBuf>,
    pub command: WorktreeCommand,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum WorktreeSwitch {
    Create {
        #[schemars(rename = "branchName")]
        branch_name: Option<String>,
        #[schemars(rename = "baseRef")]
        base_ref: Option<String>,
    },
    Bind {
        checkout: PathBuf,
    },
    Unbind,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeSwitchState {
    Pending,
    Applied,
    Failed,
    Cancelled,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct WorktreeSwitchStatus {
    pub operation_id: String,
    pub state: WorktreeSwitchState,
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum GitWorktreeRequest {
    Defer {
        #[schemars(rename = "sessionId")]
        session_id: String,
        #[schemars(rename = "clientRequestId")]
        client_request_id: String,
        #[schemars(rename = "continueTask")]
        continue_task: bool,
        change: WorktreeSwitch,
    },
    Create {
        #[schemars(rename = "sessionId")]
        session_id: String,
        #[schemars(rename = "branchName")]
        branch_name: Option<String>,
        #[schemars(rename = "baseRef")]
        base_ref: Option<String>,
    },
    Remove {
        #[schemars(rename = "sessionId")]
        session_id: String,
        checkout: PathBuf,
        #[schemars(rename = "mergedInto")]
        merged_into: String,
    },
    /// Authenticated fallback after a failed native transfer, never a CLI option.
    RecoverWithFreshContext {
        #[schemars(rename = "sessionId")]
        session_id: String,
        checkout: Option<PathBuf>,
        expected: NativeWorktreeRecovery,
    },
    RespondRemoval {
        #[schemars(rename = "sessionId")]
        session_id: String,
        #[schemars(rename = "operationId")]
        operation_id: String,
        response: crate::UserActionResponse,
    },
    SwitchStatus {
        #[schemars(rename = "sessionId")]
        session_id: String,
        #[schemars(rename = "operationId")]
        operation_id: String,
    },
    Status {
        #[schemars(rename = "sessionId")]
        session_id: String,
    },
    List {
        #[schemars(rename = "sessionId")]
        session_id: String,
    },
    Rebind {
        #[schemars(rename = "sessionId")]
        session_id: String,
        checkout: PathBuf,
    },
    Unbind {
        #[schemars(rename = "sessionId")]
        session_id: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct NativeWorktreeRecovery {
    pub path: PathBuf,
    #[ts(type = "number")]
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct GitWorktreeResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub deferred: Option<WorktreeSwitchStatus>,
    pub checkout: Option<PathBuf>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub native_recovery: Option<NativeWorktreeRecovery>,
    pub unavailable: bool,
    pub worktrees: Vec<WorktreeEntry>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub removal: Option<GitWorktreeRemoval>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct GitWorktreeRemoval {
    pub operation_id: String,
    pub checkout: PathBuf,
    pub branch: String,
    pub head: String,
    pub merged_into: String,
    pub merge_commit: String,
    #[ts(type = "number")]
    pub expires_at: i64,
    pub state: GitWorktreeRemovalState,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum GitWorktreeRemovalState {
    PendingApproval,
    Approved,
    Cancelled,
    Expired,
    Removed,
    Failed,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct WorktreeEntry {
    pub checkout: PathBuf,
    pub branch: Option<String>,
    pub session_id: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WorktreeResult {
    #[serde(default)]
    pub unavailable: bool,
    pub binding: Option<SessionWorktreeBinding>,
    pub worktrees: Vec<WorktreeEntry>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "camelCase",
    deny_unknown_fields
)]
pub enum WorktreeUpdate {
    Notice(GitPlacementNotice),
    Completed(WorktreeResult),
}

/// Execution facts are projected into the existing product Timeline.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct GitPlacementNotice {
    pub operation_id: String,
    pub action: GitPlacementAction,
    pub status: GitPlacementStatus,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum GitPlacementAction {
    Checkout,
    Branch,
    Worktree,
    Bind,
    Remove,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "kind", rename_all = "camelCase")]
#[ts(tag = "kind", rename_all = "camelCase")]
pub enum GitPlacementStatus {
    Started,
    Succeeded {
        branch: String,
        checkout: Option<String>,
    },
    Failed {
        error: talos_error::ApiError,
    },
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct WorktreeInventoryListRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum WorktreeInventoryState {
    Active,
    Idle,
    Missing,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct WorktreeInventorySession {
    pub session_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub title: Option<String>,
    pub active_turn: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct WorktreeInventoryItem {
    pub checkout: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub branch: Option<String>,
    pub state: WorktreeInventoryState,
    pub dirty: bool,
    pub sessions: Vec<WorktreeInventorySession>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct WorktreeInventoryRepo {
    pub repo_root: PathBuf,
    pub repo_name: String,
    pub items: Vec<WorktreeInventoryItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct WorktreeInventoryListResponse {
    pub default_root: PathBuf,
    pub repos: Vec<WorktreeInventoryRepo>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct WorktreeInventoryRemoveRequest {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub node_id: Option<String>,
    pub checkout: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub merged_into: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct WorktreeInventoryRemoveResponse {
    pub removed: bool,
    pub checkout: PathBuf,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub branch: Option<String>,
}
