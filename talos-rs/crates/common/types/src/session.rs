use crate::model::ModelSelection;
use crate::talos;
use crate::user_action::UserPermissionMode;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::path::PathBuf;
use talos_error::TalosError;
use ts_rs::TS;

/// A linked Git checkout verified by the Session's execution runtime.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionWorktreeBinding {
    pub checkout_root: PathBuf,
    pub git_directory: PathBuf,
    pub git_common_directory: PathBuf,
}

#[derive(
    Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, PartialOrd, Ord,
)]
#[serde(rename_all = "camelCase")]
pub enum AgentWorkKind {
    Tool,
    Terminal,
    Subagent,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct AgentWorkItem {
    pub kind: AgentWorkKind,
    pub id: String,
    pub title: Option<String>,
    pub status: Option<crate::TalosToolTaskStatus>,
    pub cancellable: bool,
    pub output: Vec<crate::TalosContentItem>,
}

/// Read-only native transcript, separate from the Talos execution journal.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct NativeHistoryMessage {
    pub id: String,
    pub role: String,
    pub text: String,
}

/// A public handoff contains no execution text or peer history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentDelegation {
    pub id: String,
    pub request_id: String,
    pub agent_id: String,
    pub queued: bool,
    /// Original responders only while a delegated Work is waiting for user input.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub waiting_session_ids: Option<Vec<String>>,
}

/// A message intentionally shared between peers. Internal decisions stay private.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct AgentExchangeMessage {
    pub sender: String,
    pub recipient: String,
    pub text: String,
}

/// Public Session operations never accept a Computer, owner or Agent selector.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionActivityParams {
    pub session_id: String,
    pub action: SessionActivityAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[serde(deny_unknown_fields)]
pub enum SessionActivityAction {
    AccountStatus,
    NativeHistory,
    Delegations,
    Exchange {
        #[serde(rename = "requestId")]
        request_id: String,
    },
    CancelDelegation {
        id: String,
    },
    BackgroundWork,
    CancelWork {
        kind: crate::AgentWorkKind,
        id: String,
    },
}

/// Execution request bound to the Provider and optional owning Agent of the authorized Session record.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionActivityRequest {
    pub session_kind: SessionKind,
    pub provider_kind: crate::AgentProviderKind,
    pub bound_agent_id: Option<String>,
    pub session_id: String,
    pub action: SessionActivityAction,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
pub enum SessionActivityResponse {
    AccountStatus {
        status: AgentAccountStatus,
    },
    NativeHistory {
        messages: Vec<crate::NativeHistoryMessage>,
    },
    Exchange {
        items: Vec<AgentExchangeMessage>,
    },
    Delegations {
        items: Vec<AgentDelegation>,
    },
    BackgroundWork {
        items: Vec<crate::AgentWorkItem>,
    },
    CancelWork {
        item: crate::AgentWorkItem,
    },
}

pub const DEFAULT_SESSION_TITLE: &str = "Untitled Session";

pub fn normalize_session_title(title: &str) -> Option<String> {
    let first_line = title.lines().next().unwrap_or_default().trim();
    let normalized = first_line
        .trim_matches('"')
        .trim_matches('\'')
        .trim_end_matches(['.', '!', '?', ':', ';', '。', '！', '？', '：', '；'])
        .trim();
    if normalized.is_empty() || normalized == DEFAULT_SESSION_TITLE {
        return None;
    }
    Some(
        normalized
            .chars()
            .take(48)
            .collect::<String>()
            .trim()
            .to_string(),
    )
    .filter(|value| !value.is_empty())
}

pub fn deterministic_session_title(first_user_text: &str) -> String {
    let compact = first_user_text
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    normalize_session_title(&compact).unwrap_or_else(|| DEFAULT_SESSION_TITLE.to_string())
}

pub fn session_title_or_fallback(generated: String, first_user_text: &str) -> String {
    normalize_session_title(&generated)
        .unwrap_or_else(|| deterministic_session_title(first_user_text))
}

/// Session-owned usage combining cumulative token accounting with the latest context snapshot.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct SessionUsage {
    pub tokens: talos::TokenUsage,
    #[serde(default)]
    pub context: Option<ContextUsage>,
}

/// Last successfully measured model-context usage for a Session.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct ContextUsage {
    pub used_tokens: u32,
    pub context_window_tokens: u32,
    pub effective_prompt_budget_tokens: u32,
    #[ts(type = "number")]
    pub measured_at: i64,
}

impl ContextUsage {
    pub fn new(
        used_tokens: u32,
        context_window_tokens: u32,
        effective_prompt_budget_tokens: u32,
        measured_at: i64,
    ) -> Option<Self> {
        if context_window_tokens == 0 {
            return None;
        }
        Some(Self {
            used_tokens,
            context_window_tokens,
            effective_prompt_budget_tokens,
            measured_at,
        })
    }

    pub fn remaining_tokens(&self) -> u32 {
        self.context_window_tokens.saturating_sub(self.used_tokens)
    }

    pub fn used_percent(&self) -> f64 {
        f64::from(self.used_tokens) / f64::from(self.context_window_tokens) * 100.0
    }
}

/// Applies and validates per-session configuration overrides.
pub struct SessionConfigOverridePolicy;

impl SessionConfigOverridePolicy {
    /// Ensures overrides only contain complete provider/model pairs.
    pub fn validate_conf(conf: &SessionConf) -> crate::TalosResult<()> {
        if let Some(model_selection) = conf.model_selection.as_ref() {
            let model_ref = &model_selection.model_ref;
            if model_ref.provider.trim().is_empty()
                || (model_ref.id.trim().is_empty()
                    && (!model_ref.id.is_empty() || model_selection.agent_options.is_none()))
            {
                return Err(talos_error::TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "Invalid Session model selection",
                ));
            }
        }
        Ok(())
    }

    /// Builds a session override for a concrete model selection.
    pub fn single_model_selection_conf(model_selection: &ModelSelection) -> SessionConf {
        SessionConf {
            model_selection: Some(model_selection.clone()),
            user_permission_mode: None,
        }
    }

    /// Merges a partial session patch into the persisted override.
    pub fn merge_conf(base: &SessionConf, patch: &SessionConf) -> SessionConf {
        let mut merged = base.clone();
        if let Some(model_selection) = patch.model_selection.clone() {
            merged.model_selection = Some(model_selection);
        }
        if let Some(user_permission_mode) = patch.user_permission_mode {
            merged.user_permission_mode = Some(user_permission_mode);
        }
        merged
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(deny_unknown_fields)]
pub struct SessionCountRequest {}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct SessionCountResponse {
    pub count: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionListRequest {
    /// Omitted preserves the standard or bound Primary list. Work requires an Agent binding.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional, inline)]
    pub kind: Option<SessionKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub after: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub pinned: Option<bool>,
    /// Sessions without a visible Project, including orphaned Project references.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub without_project: Option<bool>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub provider_kind: Option<crate::AgentProviderKind>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub bound_agent_id: Option<String>,
    /// Omitted or null preserves the existing target selection.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub limit: Option<usize>,
    #[serde(default)]
    pub offset: Option<usize>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionListResponse {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub next_cursor: Option<String>,
    pub sessions: Vec<SessionListEntry>,
}

/// A live Session list row. Activity is derived from existing Turn facts;
/// immutable SessionInfo and synchronized metadata remain unchanged.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub struct SessionListEntry {
    #[serde(flatten)]
    pub session: SessionInfo,
    /// Includes running, waiting-for-input and cancelling Turns.
    /// False does not assert a successful terminal outcome.
    pub has_active_turn: bool,
}

/// Product purpose assigned when a Session is created.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
#[ts(rename_all = "camelCase")]
pub enum SessionKind {
    #[default]
    Standard,
    Primary,
    Work,
}

impl SessionKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Standard => "standard",
            Self::Primary => "primary",
            Self::Work => "work",
        }
    }

    pub fn parse(raw: &str) -> Result<Self, TalosError> {
        match raw.trim() {
            "standard" => Ok(Self::Standard),
            "primary" => Ok(Self::Primary),
            "work" => Ok(Self::Work),
            _ => Err(TalosError::internal("Unsupported Session kind.")),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionInfo {
    pub provider_kind: crate::AgentProviderKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub bound_agent_id: Option<String>,
    #[serde(rename = "nodeId")]
    #[ts(rename = "nodeId")]
    pub node_id: String,
    pub id: String,
    #[ts(inline)]
    pub session_kind: SessionKind,
    pub title: String,
    pub user_id: String,
    pub source_type: talos::SessionSourceType,
    pub source_provider: talos::SessionSourceProvider,
    pub model_selection: ModelSelection,
    // Legacy snapshots may contain a default. Live defaults come from model/list.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional = nullable)]
    pub configured_default_mode: Option<UserPermissionMode>,
    // Null inherits the target Agent's current permission policy.
    pub effective_mode: Option<UserPermissionMode>,
    #[ts(type = "number")]
    pub created_at: u64,
    #[ts(type = "number")]
    pub last_activity: u64,
    #[ts(type = "number")]
    pub message_count: u64,
    #[serde(default)]
    pub usage: SessionUsage,
    #[serde(default)]
    #[ts(type = "string | null")]
    pub project_id: Option<String>,
    #[serde(default)]
    #[ts(type = "string | null")]
    pub current_directory: Option<PathBuf>,
    #[serde(default)]
    pub pinned: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionGetRequest {
    /// Background refreshes may only read an already running execution runtime.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub passive: bool,
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionGetResponse {
    pub session: SessionInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionDeleteRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionCloseRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionCompactRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionClearRequest {
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionRebuildViewRequest {
    pub session_id: String,
}

/// Create an independent Session through the selected completed Turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionForkRequest {
    pub session_id: String,
    pub at_turn_id: String,
    pub request_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionActiveTurnRequest {
    pub session_id: String,
}

/// Terminal-event ordering for Session history pagination.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum SessionHistorySort {
    #[default]
    Asc,
    Desc,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionHistoryRequest {
    /// Background refreshes may only read an already running execution runtime.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub passive: bool,
    /// Omitted or null selects ascending order. Keep the same sort across pages.
    #[ts(optional = nullable)]
    pub sort: Option<SessionHistorySort>,
    pub session_id: String,
    pub cursor: Option<String>,
    pub limit: Option<usize>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionPatchRequest {
    // Clear only the permission override. Null fields in conf still mean unchanged.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[ts(as = "Option<bool>", optional)]
    pub reset_permission_mode: bool,
    #[serde(default)]
    pub session_id: String,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub conf: Option<SessionConf>,
    #[serde(default)]
    #[ts(optional = nullable)]
    pub current_directory: Option<OptionalCurrentDirectoryPatch>,
    #[serde(default)]
    #[ts(optional)]
    pub pinned: Option<bool>,
    /// Manual title. Omit to preserve the existing title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
}

impl SessionPatchRequest {
    pub fn into_patch(self) -> SessionPatch {
        SessionPatch {
            reset_permission_mode: self.reset_permission_mode,
            conf: self.conf,
            current_directory: self.current_directory,
            pinned: self.pinned,
            title: self.title,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionUpdateResponse {
    pub session: SessionInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionDeleteResponse {
    pub success: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionCloseResponse {
    pub success: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionClearResponse {
    pub session: SessionInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionRebuildViewResponse {
    pub session: SessionInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[ts(rename_all = "camelCase")]
pub struct SessionCompactResponse {
    pub session: SessionInfo,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct SessionPatch {
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub reset_permission_mode: bool,
    #[serde(default)]
    pub conf: Option<SessionConf>,
    #[serde(default)]
    pub current_directory: Option<OptionalCurrentDirectoryPatch>,
    #[serde(default)]
    pub pinned: Option<bool>,
    /// Manual title. Omit to preserve the existing title.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub title: Option<String>,
}

impl SessionPatch {
    pub fn is_metadata_only(&self) -> bool {
        (self.pinned.is_some() || self.title.is_some())
            && self.conf.is_none()
            && self.current_directory.is_none()
            && !self.reset_permission_mode
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum OptionalCurrentDirectoryPatch {
    Set { path: PathBuf },
    Clear,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
/// Configuration override stored with a session.
#[serde(deny_unknown_fields)]
pub struct SessionConf {
    #[serde(default)]
    #[serde(rename = "modelSelection")]
    pub model_selection: Option<ModelSelection>,
    #[serde(default)]
    #[serde(rename = "userPermissionMode")]
    pub user_permission_mode: Option<UserPermissionMode>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectListRequest {
    /// Omitted or null preserves the existing target selection.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectCreateRequest {
    /// Omitted or null preserves the existing target selection.
    #[serde(default, rename = "nodeId")]
    #[ts(rename = "nodeId", optional)]
    pub node_id: Option<String>,
    pub name: String,
    pub directory: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectReadRequest {
    pub project_id: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectPatchRequest {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
}

impl ProjectPatchRequest {
    pub fn into_patch(self) -> ProjectPatch {
        ProjectPatch { name: self.name }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectDeleteRequest {
    pub project_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectInfo {
    #[serde(rename = "nodeId")]
    #[ts(rename = "nodeId")]
    pub node_id: String,
    pub project_id: String,
    pub name: String,
    pub directory: PathBuf,
    #[serde(default)]
    pub status: ProjectStatus,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number")]
    pub updated_at: i64,
    #[ts(type = "number")]
    pub session_count: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectListResponse {
    pub projects: Vec<ProjectInfo>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectReadResponse {
    pub project: ProjectInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectCreateResponse {
    pub project: ProjectInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectPatchResponse {
    pub project: ProjectInfo,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectDeleteResponse {
    pub success: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectStatus {
    pub state: ProjectStatusState,
    #[serde(default)]
    pub reason: Option<ProjectUnavailableReason>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProjectStatusState {
    Available,
    Missing,
    NotDirectory,
    PermissionDenied,
    #[serde(rename = "nodeUnavailable")]
    #[ts(rename = "nodeUnavailable")]
    NodeUnavailable,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "snake_case")]
pub enum ProjectUnavailableReason {
    PathNotFound,
    NotDirectory,
    PermissionDenied,
    #[serde(rename = "nodeUnavailable")]
    #[ts(rename = "nodeUnavailable")]
    NodeUnavailable,
}

impl Default for ProjectStatus {
    fn default() -> Self {
        Self {
            state: ProjectStatusState::Available,
            reason: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
pub struct ProjectPatch {
    #[serde(default)]
    #[ts(optional)]
    pub name: Option<String>,
}

pub fn normalize_current_directory(
    connection_mode: talos::TalosConnectionMode,
    current_directory: Option<PathBuf>,
) -> crate::TalosResult<Option<PathBuf>> {
    match connection_mode {
        talos::TalosConnectionMode::Remote => Ok(None),
        talos::TalosConnectionMode::Embedded => {
            let Some(path) = current_directory else {
                return Ok(None);
            };
            validate_project_directory_with_label(&path, "current directory")?;
            Ok(Some(path))
        }
    }
}

pub fn validate_project_directory(directory: &std::path::Path) -> crate::TalosResult<()> {
    validate_project_directory_with_label(directory, "project directory")
}

fn validate_project_directory_with_label(
    directory: &std::path::Path,
    label: &str,
) -> crate::TalosResult<()> {
    if !directory.is_absolute() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!(
                "{} must be an absolute path: {}",
                label,
                directory.display()
            ),
        ));
    }
    if !directory.exists() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("{} does not exist: {}", label, directory.display()),
        ));
    }
    if !directory.is_dir() {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("{} is not a directory: {}", label, directory.display()),
        ));
    }
    Ok(())
}

/// Exhaustive persisted identity of a Primary or Subagent Session.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum SessionTreeIdentity {
    #[default]
    Primary,
    Subagent {
        parent: crate::AgentTurnRef,
        tree_root_session_id: String,
        path: crate::AgentPath,
    },
}

#[cfg(test)]
#[path = "session_compatibility_tests.rs"]
mod compatibility_tests;

/// Provider-reported account facts, independent of the current Session's token usage.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentAccountStatus {
    /// None when the Provider does not support authentication status.
    pub authentication: Option<AgentAuthenticationState>,
    /// Whether the Provider is using a subscription plan or direct API credentials.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub billing_mode: Option<AgentBillingMode>,
    /// None when unsupported. An empty list means the Provider reported no pools.
    pub quota: Option<Vec<AgentQuotaPool>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentBillingMode {
    Subscription,
    ApiKey,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentAuthenticationState {
    /// Credentials are configured. Their validity is not guaranteed.
    Authenticated,
    Unauthenticated,
    NotRequired,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuotaPool {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub name: Option<String>,
    pub state: Option<AgentQuotaPoolState>,
    pub meters: Vec<AgentQuotaMeter>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentQuotaPoolState {
    Available,
    Exhausted,
    Unavailable,
    Unknown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub struct AgentQuotaMeter {
    pub window: Option<String>,
    pub resets_at: Option<String>,
    pub used: Option<f64>,
    pub limit: Option<f64>,
    pub remaining: Option<f64>,
    pub unit: Option<String>,
    /// Directly reported percentage, which may exceed 100.
    pub used_percent: Option<f64>,
    /// True when this window does not currently apply (e.g., overridden by an exhausted weekly limit).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub disabled: Option<bool>,
}
