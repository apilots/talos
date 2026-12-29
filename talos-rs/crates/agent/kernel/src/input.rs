use bytes::Bytes;
use serde::{Deserialize, Serialize};
use talos_llm_provider::ChatMessage;

/// Normalized input for one Agent turn.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserInput {
    /// Text projection consumed by prompt, title, memory, and compaction paths.
    pub text: String,
    /// Ordered file references resolved only for the current model turn.
    #[serde(default)]
    pub file_ids: Vec<String>,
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
    /// Report pending steering from the same critical section that seals the inbox.
    async fn take_final(&self) -> talos_error::TalosResult<(Vec<UserInput>, bool)> {
        Ok((
            self.take(InputBoundary::FinalAnswer).await?,
            !self.pending().await?.is_empty(),
        ))
    }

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

    async fn take(&self, boundary: InputBoundary) -> talos_error::TalosResult<Vec<UserInput>>;
    async fn prepare(&self, input: UserInput) -> talos_error::TalosResult<ActiveTurnInput>;
}

/// Where the loop is consuming admitted messages, not a persisted Turn state.
#[derive(Debug, Clone, Copy)]
pub enum InputBoundary {
    BeforeModel,
    Waiting,
    FinalAnswer,
}

impl InputBoundary {
    pub fn closes_inbox(self, empty: bool) -> bool {
        match self {
            Self::BeforeModel => false,
            Self::Waiting => true,
            Self::FinalAnswer => empty,
        }
    }
}
