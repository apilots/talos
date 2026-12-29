use bytes::Bytes;
use serde::{Deserialize, Serialize};
use talos_llm_provider::ChatMessage;
use talos_run_control::InputBoundary;

/// Normalized input for one Agent turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserInput {
    /// Text projection consumed by prompt, title, memory, and compaction paths.
    pub text: String,
    /// Ordered file references resolved only for the current model turn.
    #[serde(default)]
    pub file_ids: Vec<String>,
    /// Preserve runtime provenance across deferred input and continuation replay.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub subagent_report: bool,
}

/// Ordered, authorized file content prepared for one Kernel model Turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedAttachment {
    pub file_id: String,
    pub filename: String,
    pub media_type: String,
    pub size_bytes: u64,
    pub bytes: Bytes,
}

/// A validated user input accepted by an active Agent turn.
///
/// The Provider resolves authorization and model support on consumption.
/// Kernel owns ordering and applies the resulting view to the conversation.
#[derive(Debug, Clone)]
pub struct ActiveTurnInput {
    pub browser_uploads: Vec<talos_types::ToolInputFile>,
    pub input: UserInput,
    pub message: ChatMessage,
    pub attachment_tokens: usize,
}

/// Invocation-only access to the Provider inbox. A wait consumes raw
/// references. Model preparation resolves them only after the batch closes.
#[async_trait::async_trait]
pub trait TurnInputs: Send + Sync + std::fmt::Debug {
    async fn set_compacting(&self, _active: bool) {}
    async fn pending(&self) -> talos_error::TalosResult<Vec<(String, UserInput)>> {
        Ok(Vec::new())
    }
    async fn dispatch(
        &self,
        _ids: &[String],
        _events: Option<&tokio::sync::mpsc::Sender<crate::AgentKernelEvent>>,
    ) -> talos_error::TalosResult<bool> {
        Ok(true)
    }

    /// At a final answer, return durable pending status under the same lock that seals the inbox.
    async fn take(
        &self,
        boundary: InputBoundary,
    ) -> talos_error::TalosResult<(Vec<UserInput>, bool)>;
    async fn prepare(&self, input: UserInput) -> talos_error::TalosResult<ActiveTurnInput>;
}
