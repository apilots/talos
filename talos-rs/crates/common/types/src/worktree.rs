//! Execution-owned checkout operations shared by product entrypoints and model tools.
use crate::{AgentCaller, GitPlacement, SessionWorktreeBinding};
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use ts_rs::TS;

/// Model-facing actions are scoped to the current trusted invocation.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(
    tag = "action",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
pub enum WorktreeAction {
    List,
    Create {
        /// Short English kebab-case summary of the user's task, e.g. fix-session-timeout.
        #[schemars(rename = "branchName")]
        branch_name: Option<String>,
        #[schemars(rename = "baseRef")]
        base_ref: Option<String>,
    },
    Bind {
        checkout: PathBuf,
    },
    Remove {
        checkout: PathBuf,
        #[serde(default)]
        #[schemars(rename = "deleteBranch")]
        delete_branch: bool,
    },
}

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
    Place {
        placement: GitPlacement,
    },
    Remove {
        checkout: PathBuf,
        delete_branch: bool,
    },
}

impl From<WorktreeAction> for WorktreeCommand {
    fn from(action: WorktreeAction) -> Self {
        match action {
            WorktreeAction::List => Self::List,
            WorktreeAction::Create {
                base_ref,
                branch_name,
            } => Self::Place {
                placement: GitPlacement::CreateWorktree {
                    base_ref,
                    branch_name,
                },
            },
            WorktreeAction::Bind { checkout } => Self::Place {
                placement: GitPlacement::BindWorktree { checkout },
            },
            WorktreeAction::Remove {
                checkout,
                delete_branch,
            } => Self::Remove {
                checkout,
                delete_branch,
            },
        }
    }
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
    pub caller: Option<AgentCaller>,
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
pub enum GitWorktreeRequest {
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
pub struct GitWorktreeResponse {
    pub checkout: Option<PathBuf>,
    pub unavailable: bool,
    pub worktrees: Vec<WorktreeEntry>,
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
