use std::future::Future;
use std::pin::Pin;

use serde::{Deserialize, Serialize};
use talos_error::TalosResult;
use talos_prompt::CompactPromptCursor;

pub use talos_prompt::{
    SessionPromptEntryHeader, SessionPromptMessage, SessionPromptSummary,
    SessionToolExchangeContext, SessionToolExchangeOutcome, SessionToolResultContext,
    TalosMessageRole as SessionPromptMessageRole,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionPromptSourceTurn {
    pub turn_id: String,
    /// Contiguous consumed canonical position; partial Turn windows may end at
    /// a message creation fact before the unchanged canonical terminal fact.
    pub completed_event_seq: i64,
    pub completed_at: i64,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub omitted: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub delivery_attributed: bool,
}

/// The renderer consumes only the prompt. Coverage stays with the Kernel
/// because a partial Turn can advance memory without completing that Turn.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SessionPromptContext {
    #[serde(flatten)]
    pub prompt: talos_prompt::SessionPromptContext,
    pub source_turns: Vec<SessionPromptSourceTurn>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, Default, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionPromptRecentWindow {
    #[default]
    Latest,
    OldestUncovered,
}

#[derive(Debug, Clone)]
pub struct SessionPromptContextConfig {
    /// Optional canonical message-fact window before independent projections.
    /// Budget adaptation narrows this window without disabling a content class.
    pub source_message_limit: Option<usize>,
    pub compact_cursor: Option<CompactPromptCursor>,
    pub recent_window: SessionPromptRecentWindow,
    pub recent_messages_limit: usize,
    pub recent_tool_results_limit: usize,
    pub tool_output_max_chars: usize,
    pub recent_tool_exchanges_limit: usize,
    pub tool_exchange_max_chars: usize,
    pub include_summary: bool,
    pub summary_recent_count: usize,
    pub summary_max_chars: usize,
    pub exclude_delivery_inputs: bool,
}

pub type SessionPromptContextFuture<'a> =
    Pin<Box<dyn Future<Output = TalosResult<SessionPromptContext>> + Send + 'a>>;

/// Provider-owned source for one bounded Kernel prompt projection.
///
/// Implementations derive this projection from Talos canonical Session history
/// and Provider-private summaries. They must not expose Store records or create
/// another product history authority.
pub trait SessionPromptContextSource: Send + Sync {
    fn load(&self, config: SessionPromptContextConfig) -> SessionPromptContextFuture<'_>;
}
