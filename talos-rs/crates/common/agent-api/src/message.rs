use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use talos_types::{
    AgentUserContent, ContextCompactionMetrics, ContextCompactionOutcome, ContextCompactionStage,
    ContextCompactionTrigger, TalosContentItem, TalosTimelineNoticeLevel, TalosToolProgressKind,
    ToolArguments,
};
use ts_rs::TS;

impl AgentMessage {
    /// Reserved for runtime-generated reports. The message body is untrusted.
    pub const SUBAGENT_REPORT_PREFIX: &'static str = "msg_subagent_report_";

    pub fn is_subagent_report(&self) -> bool {
        self.message_id.starts_with(Self::SUBAGENT_REPORT_PREFIX)
    }

    /// Extract an exact typed action reply, including live tool responses.
    pub fn user_action_response(&self) -> Option<(&str, &talos_types::UserActionResponse)> {
        let [block] = self.blocks.as_slice() else {
            return None;
        };
        let AgentMessageBlockContent::UserContent(AgentUserContent::UserActionResponse {
            action_id,
            response,
        }) = &block.content
        else {
            return None;
        };
        Some((action_id, response))
    }
}

/// Canonical message shared by Agent execution, history, protocol, and SDK.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentMessage {
    pub message_id: String,
    pub turn_id: String,
    pub role: AgentMessageRole,
    pub status: AgentMessageStatus,
    pub blocks: Vec<AgentMessageBlock>,
    #[ts(type = "number")]
    pub created_at: i64,
    #[ts(type = "number | null")]
    pub completed_at: Option<i64>,
}

/// Author of one canonical Agent message.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentMessageRole {
    User,
    Agent,
    Tool,
    System,
}

/// Lifecycle status of one canonical Agent message.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentMessageStatus {
    InProgress,
    Completed,
    Failed,
    Cancelled,
}

/// One typed lifecycle block inside an Agent message.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentMessageBlock {
    pub block_id: String,
    pub status: AgentMessageBlockStatus,
    pub content: AgentMessageBlockContent,
    #[ts(type = "number")]
    pub started_at: i64,
    #[ts(type = "number | null")]
    pub completed_at: Option<i64>,
}

/// Lifecycle status of one Agent message block.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentMessageBlockStatus {
    Queued,
    Running,
    WaitingForInput,
    Completed,
    Failed,
    Cancelled,
}

/// Closed union of content that can appear in canonical Agent history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum AgentMessageBlockContent {
    UserContent(AgentUserContent),
    Reasoning(AgentReasoning),
    AssistantText(AgentAssistantText),
    ToolCall(AgentToolCall),
    ToolResult(AgentToolResult),
    ExecutionSummary(AgentExecutionSummary),
    ContextCompaction(AgentContextCompaction),
    SystemNotice(AgentSystemNotice),
}

/// Model reasoning content safe to expose through the Agent API.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentReasoning {
    pub text: String,
}

/// User-visible phase of Agent-authored text.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum AgentAssistantTextPhase {
    Pending,
    Commentary,
    FinalAnswer,
}

/// Agent-authored user-visible text with an explicit presentation phase.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentAssistantText {
    pub phase: AgentAssistantTextPhase,
    pub text: String,
}

/// Typed Tool invocation emitted by an Agent Provider.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentToolCall {
    pub call_id: String,
    pub name: String,
    pub arguments: AgentToolCallArguments,
    pub progress: Vec<AgentToolProgress>,
}

/// Structured lifecycle of streamed Tool arguments.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(
    tag = "state",
    rename_all = "camelCase",
    rename_all_fields = "camelCase"
)]
pub enum AgentToolCallArguments {
    Streaming {
        #[schemars(rename = "jsonFragment")]
        json_fragment: String,
    },
    Complete {
        value: ToolArguments,
    },
}

/// One typed progress observation for a running Tool call.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentToolProgress {
    pub kind: TalosToolProgressKind,
    pub text: String,
    #[ts(type = "number")]
    pub occurred_at: i64,
}

/// Typed Tool result linked to one Tool invocation by `call_id`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentToolResult {
    pub metrics: Option<talos_types::ToolExecutionMetrics>,
    pub call_id: String,
    pub tool_name: String,
    pub content: Vec<TalosContentItem>,
    pub is_error: bool,
}

/// Bounded execution summary produced during one Agent Turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentExecutionSummary {
    pub text: String,
}

/// Typed context-compaction progress or final outcome.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentContextCompaction {
    pub trigger: ContextCompactionTrigger,
    pub stage: ContextCompactionStage,
    pub outcome: Option<ContextCompactionOutcome>,
    pub metrics: Option<ContextCompactionMetrics>,
    pub message: Option<String>,
}

/// Typed system notice emitted as part of Agent execution history.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AgentSystemNotice {
    pub level: TalosTimelineNoticeLevel,
    pub content: SystemNoticeContent,
}

/// Notice presentation retains text, nonfatal prompt warnings, or the shared error contract.
/// Add variants only for distinct presentation semantics, never domain error categories.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", content = "data", rename_all = "camelCase")]
pub enum SystemNoticeContent {
    SteeringWithdrawn(String),
    Text(String),
    Error(talos_error::ApiError),
    PromptWarning(PromptWarningNotice),
    GitPlacement(GitPlacementNotice),
    PrimaryOutcome(PrimaryTurnOutcomeNotice),
}

/// Public terminal outcome classification for a finished Primary Turn.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum PrimaryTurnOutcomeKind {
    /// Public assistant reply rendered once as an assistant message.
    Reply,
    /// Work or peer handoff accepted; the outer request remains open.
    Handoff,
    /// Internal peer-only exchange settled without an assistant chat bubble.
    Activity,
    /// Turn stopped or cancelled.
    Stopped,
    /// Turn failed with a safe public error.
    Failed,
}

/// Validated public terminal outcome published for one finished Primary Turn.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PrimaryTurnOutcomeNotice {
    pub kind: PrimaryTurnOutcomeKind,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub request_id: Option<String>,
    #[serde(default)]
    pub agent_ids: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub file_ids: Option<Vec<String>>,
    /// Safe public reply or acknowledgement of an accepted handoff.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub text: Option<String>,
    /// Safe public error when `kind == Failed`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[ts(optional)]
    pub error: Option<talos_error::ApiError>,
}

impl PrimaryTurnOutcomeNotice {
    pub fn public_text(&self) -> Option<&str> {
        self.text.as_deref().filter(|text| !text.is_empty())
    }

    /// Both an acknowledgement and a later reply finish their own Primary Turn.
    pub fn assistant_message(
        &self,
        identity: &talos_types::AgentTurnRef,
        event_seq: i64,
        occurred_at: i64,
    ) -> Option<AgentMessage> {
        // A stopped or superseded handoff retains its original public text.
        // Peer-only activity and direct stops never carry text.
        if self.kind == PrimaryTurnOutcomeKind::Failed {
            return None;
        }
        let text = self.public_text()?;
        let message_id = format!("primary-outcome:{}:{event_seq}", identity.turn_id);
        let block_id = format!("{message_id}:text");
        Some(AgentMessage {
            message_id,
            turn_id: identity.turn_id.clone(),
            role: AgentMessageRole::Agent,
            status: AgentMessageStatus::Completed,
            blocks: vec![AgentMessageBlock {
                block_id,
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::AssistantText(AgentAssistantText {
                    phase: AgentAssistantTextPhase::FinalAnswer,
                    text: text.to_owned(),
                }),
                started_at: occurred_at,
                completed_at: Some(occurred_at),
            }],
            created_at: occurred_at,
            completed_at: Some(occurred_at),
        })
    }
}

pub use talos_types::{GitPlacementAction, GitPlacementNotice, GitPlacementStatus};

/// Nonfatal prompt assembly outcome, kept in execution order. The reviewed
/// English message serves clients without localization; warning fields own UI
/// translation. Server paths and diagnostic sources are deliberately excluded.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PromptWarningNotice {
    pub message: String,
    pub warning: PromptWarning,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(tag = "type", rename_all = "camelCase")]
#[ts(tag = "type", rename_all = "camelCase")]
pub enum PromptWarning {
    BootstrapFileMissing {
        file: PromptWarningFile,
    },
    BootstrapFileTruncated {
        file: PromptWarningFile,
        #[serde(rename = "injectedChars")]
        injected_chars: u32,
        #[serde(rename = "rawChars")]
        raw_chars: u32,
    },
    BootstrapFileDropped {
        file: PromptWarningFile,
    },
    DynamicSectionsDropped {
        count: u32,
    },
}

/// Bootstrap document identity, independent of its server storage location.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, JsonSchema, TS)]
#[serde(rename_all = "camelCase")]
pub enum PromptWarningFile {
    Agents,
    Soul,
    Identity,
    User,
    Heartbeat,
}

impl PromptWarningFile {
    pub fn file_name(self) -> &'static str {
        match self {
            Self::Agents => "AGENTS.md",
            Self::Soul => "SOUL.md",
            Self::Identity => "IDENTITY.md",
            Self::User => "USER.md",
            Self::Heartbeat => "HEARTBEAT.md",
        }
    }
}

impl AgentSystemNotice {
    /// Safe English presentation for clients without localization support.
    pub fn message(&self) -> &str {
        match &self.content {
            SystemNoticeContent::SteeringWithdrawn(_) => "Message withdrawn.",
            SystemNoticeContent::Text(message) => message,
            SystemNoticeContent::Error(error) => &error.message,
            SystemNoticeContent::PromptWarning(notice) => &notice.message,
            SystemNoticeContent::GitPlacement(notice) => match &notice.status {
                GitPlacementStatus::Started => "Creating a Git checkout.",
                GitPlacementStatus::Succeeded { .. } => "Git checkout is ready.",
                GitPlacementStatus::Failed { error } => &error.message,
            },
            SystemNoticeContent::PrimaryOutcome(outcome) => outcome
                .public_text()
                .filter(|_| outcome.kind != PrimaryTurnOutcomeKind::Stopped)
                .or_else(|| outcome.error.as_ref().map(|error| error.message.as_str()))
                .unwrap_or(match outcome.kind {
                    PrimaryTurnOutcomeKind::Reply => "",
                    PrimaryTurnOutcomeKind::Handoff => "Work handed off.",
                    PrimaryTurnOutcomeKind::Activity => "Agent activity updated.",
                    PrimaryTurnOutcomeKind::Stopped => "Turn stopped.",
                    PrimaryTurnOutcomeKind::Failed => "Turn failed.",
                }),
        }
    }
}

#[cfg(test)]
#[path = "message_tests.rs"]
mod tests;

/// Collect only the final assistant text within the supplied UTF-8 byte limit.
pub fn bounded_final_answer(messages: &[AgentMessage], max_bytes: usize) -> (String, bool) {
    let mut output = String::new();
    for text in messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter_map(|block| {
            let AgentMessageBlockContent::AssistantText(text) = &block.content else {
                return None;
            };
            (text.phase == AgentAssistantTextPhase::FinalAnswer).then_some(text.text.as_str())
        })
    {
        let separator = usize::from(!output.is_empty());
        if output.len() + separator + text.len() <= max_bytes {
            if separator == 1 {
                output.push('\n');
            }
            output.push_str(text);
            continue;
        }
        let remaining = max_bytes.saturating_sub(output.len());
        if remaining > separator {
            if separator == 1 {
                output.push('\n');
            }
            let available = remaining - separator;
            let mut boundary = available.min(text.len());
            while !text.is_char_boundary(boundary) {
                boundary -= 1;
            }
            output.push_str(&text[..boundary]);
        }
        return (output, true);
    }
    (output, false)
}
