//! Read the branch choices for an authorized project or active Session checkout.

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitCheckoutRequest {
    pub source: GitCheckoutSource,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
#[ts(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum GitCheckoutSource {
    Project { project_id: String },
    Session { session_id: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitCheckoutResponse {
    pub checkout: Option<GitCheckoutContext>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitCheckoutContext {
    pub checkout_root: String,
    /// Fully qualified current branch. A detached checkout has no branch.
    pub current_branch: Option<String>,
    pub branches: Vec<GitBranchRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct GitBranchRef {
    /// Full ref accepted by Git placement, such as refs/heads/main.
    pub full_ref: String,
    pub name: String,
    pub kind: GitBranchKind,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum GitBranchKind {
    Local,
    RemoteTracking,
}
