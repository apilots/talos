//! Provider-native management anchored to an authorized Talos Session.
//!
//! Calls use idle Worker maintenance admission. Live execution observations use
//! the separate Session activity API. Native list page sizes belong to the Agent.
//!
//! Native IDs never identify Talos Sessions. The Worker derives the provider and cwd from
//! the authorized anchor, verifies list-entry targets against an authoritative page with
//! identical filters, and rejects restricted child sessions. Protocol metadata and account
//! management are deliberately outside this business contract.

use std::collections::BTreeMap;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use ts_rs::TS;

use crate::{AgentBackgroundWork, AgentExternalTokenUsage};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct NativeSessionRequest {
    /// The authorized Talos Session, including the destination for Open and Fork.
    pub session_id: String,
    pub command: AgentNativeSessionCommand,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentNativeArchiveFilter {
    Exclude,
    Include,
    Only,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeSessionTarget {
    Current,
    ListEntry {
        #[ts(rename = "sessionId")]
        session_id: String,
        /// Cursor of the page containing the entry, including a valid empty-string token.
        #[ts(rename = "pageCursor")]
        page_cursor: Option<String>,
        /// Null means the protocol default, Exclude. Keep this filter across all pages.
        archived: Option<AgentNativeArchiveFilter>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeSessionCommand {
    Capabilities,
    Providers,
    /// Read display-only authentication state; never initiate login or logout.
    AuthStatus,
    /// Return only cursors announced on the currently bound native root.
    Cursors,
    DisableProvider {
        #[ts(rename = "providerId")]
        provider_id: String,
    },
    /// Configure the external Agent with explicit caller input. Never copy Talos credentials.
    SetProvider {
        #[ts(rename = "providerId")]
        provider_id: String,
        #[ts(rename = "apiType")]
        api_type: AgentNativeLlmProtocol,
        #[ts(rename = "baseUrl")]
        base_url: String,
        headers: BTreeMap<String, String>,
    },
    /// Create and bind a native session to this empty, quiescent Talos destination.
    New {
        #[ts(rename = "configOptions")]
        config_options: Option<Vec<AgentNativeInitialConfigOption>>,
    },
    List {
        /// Null requests the first page; an empty string is a valid subsequent-page token.
        cursor: Option<String>,
        archived: Option<AgentNativeArchiveFilter>,
    },
    Status {
        target: AgentNativeSessionTarget,
    },
    /// Null resolves defaults for a new native session without creating one.
    Options {
        target: Option<AgentNativeSessionTarget>,
    },
    SetConfig {
        #[ts(rename = "configId")]
        config_id: String,
        value: AgentNativeConfigValue,
    },
    SetTitle {
        target: AgentNativeSessionTarget,
        title: String,
    },
    /// Bind the active fork to this empty, quiescent Talos destination. Never orphan it.
    Fork {
        target: AgentNativeSessionTarget,
        /// Only an announced source cursor with a currently enabled fork capability is valid.
        #[ts(rename = "cursorId")]
        cursor_id: Option<String>,
        #[ts(rename = "configOptions")]
        config_options: Option<Vec<AgentNativeInitialConfigOption>>,
    },
    Archive {
        target: AgentNativeSessionTarget,
        archived: bool,
    },
    Delete {
        target: AgentNativeSessionTarget,
    },
    /// Close native runtime resources while retaining any saved native history.
    Close {
        target: AgentNativeSessionTarget,
    },
    /// Resume with complete retained-history replay and bind only an empty, quiescent
    /// Talos destination. This activates the native session; it is not a read-only query.
    Open {
        target: AgentNativeSessionTarget,
        #[ts(rename = "configOptions")]
        config_options: Option<Vec<AgentNativeInitialConfigOption>>,
    },
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeSessionCapabilities {
    pub providers: bool,
    pub auth_status: bool,
    pub cursors: bool,
    pub new: bool,
    pub list: bool,
    pub status: bool,
    pub options: bool,
    pub set_config: bool,
    pub set_title: bool,
    pub fork: bool,
    pub archive: bool,
    pub delete: bool,
    pub close: bool,
    pub open: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeLlmProtocol {
    Anthropic,
    OpenAi,
    Azure,
    Vertex,
    Bedrock,
    Unsupported { kind: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeProviderConfig {
    pub api_type: AgentNativeLlmProtocol,
    pub base_url: String,
}

/// Current provider routing contains no secret headers; null means disabled.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeProviderInfo {
    pub provider_id: String,
    pub supported: Vec<AgentNativeLlmProtocol>,
    pub required: bool,
    pub current: Option<AgentNativeProviderConfig>,
}

/// An Agent-owned position. IDs are opaque and are never reconstructed by a client.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeCursor {
    pub cursor_id: String,
    pub anchor: AgentNativeCursorAnchor,
    pub capabilities: AgentNativeCursorCapabilities,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeCursorCapabilities {
    pub fork: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeCursorPosition {
    Before,
    After,
    Unsupported { kind: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeCursorAnchor {
    UserMessage {
        #[ts(rename = "messageId")]
        message_id: String,
        position: AgentNativeCursorPosition,
    },
    AgentMessage {
        #[ts(rename = "messageId")]
        message_id: String,
        position: AgentNativeCursorPosition,
    },
    AgentThought {
        #[ts(rename = "messageId")]
        message_id: String,
        position: AgentNativeCursorPosition,
    },
    SessionMessage {
        #[ts(rename = "messageId")]
        message_id: String,
        position: AgentNativeCursorPosition,
    },
    ToolCall {
        #[ts(rename = "toolCallId")]
        tool_call_id: String,
        position: AgentNativeCursorPosition,
    },
    Compaction {
        #[ts(rename = "compactionId")]
        compaction_id: String,
        position: AgentNativeCursorPosition,
    },
    Unsupported {
        kind: String,
    },
}

/// Configured credentials do not guarantee they are valid or that subscription quota remains.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeAuthState {
    Authenticated,
    Unauthenticated,
    NotRequired,
    Unknown,
    Unsupported { kind: String },
}

/// Display-only account information. Never use fields as identity keys or telemetry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeAuthAccount {
    pub label: String,
    pub description: Option<String>,
    pub active: Option<bool>,
    pub name: Option<String>,
    pub email: Option<String>,
    pub organization: Option<String>,
}

/// Provider-owned metadata. Null archived means unreported, rather than false.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeSessionInfo {
    pub session_id: String,
    pub cwd: String,
    pub additional_directories: Vec<String>,
    pub title: Option<String>,
    /// Original provider RFC 3339 timestamp, preserving its precision and time zone.
    /// This is external metadata, not a Talos lifecycle timestamp.
    pub updated_at: Option<String>,
    pub archived: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeSessionStatus {
    Open,
    Saved,
    /// Consumers treat an unrecognized native status conservatively as saved.
    Unsupported {
        kind: String,
    },
}

/// A read-only foreground snapshot. Repeated idle snapshots are not completions or billing.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeSessionState {
    Running {
        background: Option<Vec<AgentBackgroundWork>>,
    },
    Idle {
        #[ts(rename = "stopReason")]
        stop_reason: Option<Box<AgentNativeStopReason>>,
        usage: Option<AgentExternalTokenUsage>,
        background: Option<Vec<AgentBackgroundWork>>,
    },
    RequiresAction {
        background: Option<Vec<AgentBackgroundWork>>,
    },
    Unknown {
        background: Option<Vec<AgentBackgroundWork>>,
    },
    Unsupported {
        kind: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeStopReason {
    EndTurn,
    MaxTokens,
    MaxTurnRequests,
    Refusal,
    Cancelled,
    /// The adapter translates a provider failure through the existing public error owner.
    Error {
        error: Option<talos_error::ApiError>,
    },
    Unsupported {
        kind: String,
    },
}

/// Ordered setup override. None omits setup overrides; Some([]) explicitly sends none.
/// Unlike SetConfig, the Agent ignores unknown IDs and disallowed known values at setup.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeInitialConfigOption {
    pub config_id: String,
    pub value: AgentNativeConfigValue,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeConfigValue {
    Id { value: String },
    Boolean { value: bool },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeConfigCategory {
    Mode,
    Model,
    ModelConfig,
    ThoughtLevel,
    Speed,
    Unsupported { kind: String },
}

/// Known advertised options are mutable. ACP defines no readOnly or immutable flag.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeConfigOption {
    pub config_id: String,
    pub name: String,
    pub description: Option<String>,
    /// A display hint only; missing or unknown categories do not disable known controls.
    pub category: Option<AgentNativeConfigCategory>,
    pub kind: AgentNativeConfigKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeConfigKind {
    Select {
        #[ts(rename = "currentValue")]
        current_value: String,
        options: AgentNativeConfigChoices,
    },
    Boolean {
        #[ts(rename = "currentValue")]
        current_value: bool,
    },
    Unsupported {
        kind: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    content = "data",
    rename_all = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentNativeConfigChoices {
    Ungrouped(Vec<AgentNativeConfigChoice>),
    Grouped(Vec<AgentNativeConfigGroup>),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeConfigChoice {
    pub value: String,
    pub name: String,
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentNativeConfigGroup {
    pub group_id: String,
    pub name: String,
    pub options: Vec<AgentNativeConfigChoice>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeAvailableCommand {
    Command {
        name: String,
        description: String,
        input: Option<AgentNativeCommandInput>,
    },
    Skill {
        name: String,
        description: String,
        path: Option<String>,
    },
    Unsupported {
        kind: String,
        name: String,
        description: String,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase", deny_unknown_fields)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeCommandInput {
    Text { hint: String },
    Unsupported { kind: String },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(
    tag = "type",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum AgentNativeSessionResult {
    Capabilities {
        capabilities: AgentNativeSessionCapabilities,
    },
    Providers {
        providers: Vec<AgentNativeProviderInfo>,
    },
    ProviderConfigured,
    AuthStatus {
        state: AgentNativeAuthState,
        accounts: Vec<AgentNativeAuthAccount>,
    },
    ProviderDisabled,
    Cursors {
        cursors: Vec<AgentNativeCursor>,
    },
    List {
        data: Vec<AgentNativeSessionInfo>,
        #[ts(rename = "nextCursor")]
        next_cursor: Option<String>,
    },
    Status {
        status: AgentNativeSessionStatus,
        state: Option<AgentNativeSessionState>,
    },
    Options {
        #[ts(rename = "configOptions")]
        config_options: Vec<AgentNativeConfigOption>,
        #[ts(rename = "availableCommands")]
        available_commands: Vec<AgentNativeAvailableCommand>,
    },
    /// The active native fork is owned by the authorized, formerly empty Talos destination.
    Fork {
        #[ts(rename = "sessionId")]
        session_id: String,
        #[ts(rename = "configOptions")]
        config_options: Vec<AgentNativeConfigOption>,
        #[ts(rename = "availableCommands")]
        available_commands: Vec<AgentNativeAvailableCommand>,
    },
    /// Retained history is projected through the existing Session activity owner.
    Opened {
        #[ts(rename = "sessionId")]
        session_id: String,
        #[ts(rename = "configOptions")]
        config_options: Vec<AgentNativeConfigOption>,
        #[ts(rename = "availableCommands")]
        available_commands: Vec<AgentNativeAvailableCommand>,
    },
    /// Full authoritative replacement, including any dependent option changes.
    Configured {
        #[ts(rename = "configOptions")]
        config_options: Vec<AgentNativeConfigOption>,
    },
    /// The stored title, which may differ from the submitted title after normalization.
    Title {
        title: String,
    },
    Archived {
        archived: bool,
    },
    Deleted,
    Closed,
}

#[cfg(test)]
#[path = "native_session_tests.rs"]
mod tests;
