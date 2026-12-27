use super::*;
use crate::{ToolExecutionMode, ToolExecutionOutput};
use serde::{Deserialize, Serialize};
use std::fmt;
use std::path::PathBuf;
use talos_skills::{SkillRoots, SkillSelector};
use talos_types::talos::ToolArguments;
use talos_types::{UserActionParams, UserActionResponse};

pub(super) type PreparedSessionCompaction = Option<(
    Option<talos_prompt::PromptAssembly>,
    SessionHistoryCompaction,
)>;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolCallRecord {
    pub call_id: String,
    pub name: String,
    #[serde(default)]
    pub arguments: ToolArguments,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionMemoryOutput {
    pub title: String,
    #[serde(default)]
    pub facts: Vec<String>,
    #[serde(default)]
    pub preferences: Vec<String>,
    #[serde(default)]
    pub open_tasks: Vec<String>,
    #[serde(default)]
    pub risks: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_memory: Option<crate::KernelWorkingMemory>,
    #[serde(default)]
    pub memory_candidates: Vec<talos_memory::MemoryCandidate>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub(super) enum DreamMemoryModelOutput {
    Compaction {
        title: String,
        #[serde(default)]
        facts: Vec<String>,
        #[serde(default)]
        preferences: Vec<String>,
        #[serde(default)]
        open_tasks: Vec<String>,
        #[serde(default)]
        risks: Vec<String>,
        #[serde(default)]
        working_memory: Option<Box<crate::KernelWorkingMemory>>,
        #[serde(default)]
        memory_candidates: Vec<serde_json::Value>,
    },
    Maintenance {
        #[serde(default)]
        memory_candidates: Vec<serde_json::Value>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionCompactionStatus {
    Normal,
    Recovery,
    Blocked,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionCompactionBlockedReason {
    PromptBudgetExhaustedAfterCompaction,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionCompactionState {
    pub status: SessionCompactionStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub blocked_reason: Option<SessionCompactionBlockedReason>,
}

impl SessionCompactionState {
    pub fn normal() -> Self {
        Self {
            status: SessionCompactionStatus::Normal,
            blocked_reason: None,
        }
    }

    pub fn recovery() -> Self {
        Self {
            status: SessionCompactionStatus::Recovery,
            blocked_reason: None,
        }
    }

    pub fn blocked_prompt_budget_exhausted() -> Self {
        Self {
            status: SessionCompactionStatus::Blocked,
            blocked_reason: Some(
                SessionCompactionBlockedReason::PromptBudgetExhaustedAfterCompaction,
            ),
        }
    }

    pub fn is_blocked(&self) -> bool {
        self.status == SessionCompactionStatus::Blocked
    }

    pub fn is_recovery(&self) -> bool {
        self.status == SessionCompactionStatus::Recovery
    }
}

#[derive(Debug, Clone)]
pub struct GeneralTurnResult {
    pub last_model_usage: TokenUsage,
    pub prompt_diagnostics: PromptDiagnostics,
    pub outcome: GeneralTurnOutcome,
}

#[cfg(test)]
impl GeneralTurnResult {
    pub(crate) fn output_items(&self) -> &[KernelRunItem] {
        match &self.outcome {
            GeneralTurnOutcome::Completed { output_items, .. }
            | GeneralTurnOutcome::Waiting { output_items, .. } => output_items,
        }
    }

    pub(crate) fn output_text(&self) -> &str {
        self.output_items()
            .iter()
            .rev()
            .find_map(|item| match item {
                KernelRunItem::OutputText { text } => Some(text.as_str()),
                KernelRunItem::UserInput { .. }
                | KernelRunItem::Reasoning { .. }
                | KernelRunItem::ExecutionSummary { .. }
                | KernelRunItem::ToolCall { .. }
                | KernelRunItem::ToolResult { .. } => None,
            })
            .unwrap_or_default()
    }

    pub(crate) fn stop_reason(&self) -> StopReason {
        match &self.outcome {
            GeneralTurnOutcome::Completed { stop_reason, .. } => *stop_reason,
            GeneralTurnOutcome::Waiting { .. } => StopReason::WaitingUserAction,
        }
    }

    pub(crate) fn usage(&self) -> &TokenUsage {
        match &self.outcome {
            GeneralTurnOutcome::Completed { usage, .. }
            | GeneralTurnOutcome::Waiting { usage, .. } => usage,
        }
    }

    pub(crate) fn metrics(&self) -> &TurnExecutionMetrics {
        match &self.outcome {
            GeneralTurnOutcome::Completed { metrics, .. }
            | GeneralTurnOutcome::Waiting { metrics, .. } => metrics,
        }
    }
}

#[derive(Debug, Clone)]
pub struct PreparedGeneralTurn {
    pub(crate) registration: Option<Arc<crate::tool_execution::registration::RegistrationGuard>>,
    pub trajectory: Option<Arc<dyn crate::trajectory::KernelTrajectoryRecorder>>,
    pub browser_uploads: Vec<talos_types::ToolInputFile>,
    pub session_id: String,
    pub user_id: String,
    pub invocation_id: String,
    pub provider_kind: talos_types::AgentProviderKind,
    pub bound_agent_id: Option<String>,
    pub workspace_id: String,
    pub project_root: Option<PathBuf>,
    pub selected_model: String,
    pub max_output_tokens: Option<u32>,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub speed: ModelSpeed,
    pub attachment_tokens: usize,
    pub image_input_enabled: bool,
    pub messages: Vec<ChatMessage>,
    pub maintenance_usage: TokenUsage,
    pub tool_selection_request: talos_tools::ToolSelectionRequest,
    pub prompt_diagnostics: PromptDiagnostics,
    pub prompt_warning_state: Option<PromptWarningState>,
    pub stream_tx: Option<mpsc::Sender<AgentKernelEvent>>,
    pub message_rx: Option<Arc<std::sync::Mutex<mpsc::Receiver<crate::ActiveTurnInputDelivery>>>>,
    /// Harness-owned Run capabilities propagated to Tool execution.
    pub run_tasks: talos_run_control::RunTaskGroup,
}

#[derive(Debug, Clone)]
pub struct ExecutedTurnArtifacts {
    pub output_text: String,
    pub output_items: Vec<KernelRunItem>,
    pub stop_reason: StopReason,
    pub usage: TokenUsage,
    pub last_model_usage: TokenUsage,
    pub metrics: TurnExecutionMetrics,
    pub tool_call_log: Vec<ToolCallRecord>,
    pub tool_result_log: Vec<ToolResultLog>,
    pub pending_user_action: Option<PendingUserActionRequest>,
    pub final_answer_streamed: bool,
}

#[derive(Debug, Clone)]
pub enum GeneralTurnOutcome {
    Completed {
        output_items: Vec<KernelRunItem>,
        stop_reason: StopReason,
        usage: TokenUsage,
        metrics: TurnExecutionMetrics,
    },
    Waiting {
        output_items: Vec<KernelRunItem>,
        pending_action: Box<PendingUserActionRequest>,
        usage: TokenUsage,
        metrics: TurnExecutionMetrics,
    },
}

pub enum AgentKernelContinuation {
    UserAction(AgentKernelUserActionContinuation),
}

pub struct AgentKernelUserActionContinuation {
    pub call_id: String,
    pub tool_name: String,
    pub response: UserActionResponse,
    pub sandbox_request_fingerprint: Option<String>,
    pub original_call: Option<AgentKernelContinuationToolCall>,
    pub tool_calls: Vec<FunctionCall>,
    pub tool_messages: Vec<ChatMessage>,
    pub deferred_tool_calls: Vec<FunctionCall>,
    pub deferred_inputs: Option<crate::DeferredTurnInputs>,
    pub replay_dynamic_tool_results:
        std::collections::HashMap<String, crate::execution::ReplayDynamicToolResult>,
    pub execution_metrics: TurnExecutionMetrics,
}

#[derive(Debug, Clone)]
pub struct AgentKernelContinuationToolCall {
    pub item_id: Option<String>,
    pub call_id: String,
    pub tool_name: String,
    pub arguments: DynamicToolArguments,
    pub reasoning_continuation: Option<ReasoningContinuation>,
}

#[derive(Debug, Clone)]
pub struct GeneralTurnPolicyStop {
    pub output_text: String,
    pub stop_reason: StopReason,
}

pub trait GeneralTurnPolicy: Send + Sync {
    fn before_step_request(&self, _request: &mut GeneralTurnStepRequest) -> TalosResult<()> {
        Ok(())
    }

    fn after_step_result(
        &self,
        _result: &mut GeneralTurnStepResult,
    ) -> TalosResult<Option<GeneralTurnPolicyStop>> {
        Ok(None)
    }

    fn before_user_action_resume(
        &self,
        _resume: &mut AgentKernelUserActionContinuation,
    ) -> TalosResult<()> {
        Ok(())
    }

    fn after_tool_batch(
        &self,
        _batch: &mut GeneralTurnToolBatch,
    ) -> TalosResult<Option<GeneralTurnPolicyStop>> {
        Ok(None)
    }
}

#[derive(Debug, Default)]
pub struct BuiltInGeneralTurnPolicy;

impl GeneralTurnPolicy for BuiltInGeneralTurnPolicy {}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelFinishReason {
    Stop,
    ToolCalls,
    Length,
    Other,
}

impl ModelFinishReason {
    pub(crate) fn from_provider(value: Option<&str>, has_tool_calls: bool) -> Self {
        if has_tool_calls {
            return Self::ToolCalls;
        }
        match value {
            Some("stop") | None => Self::Stop,
            Some("tool_calls") => Self::ToolCalls,
            Some("length") | Some("max_tokens") => Self::Length,
            Some(_) => Self::Other,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum GeneralTurnStepDisposition {
    ContinueWithTools,
    FinalResponse,
}

#[derive(Debug, Clone)]
pub struct GeneralTurnLoopState {
    pub browser_uploads: Vec<talos_types::ToolInputFile>,
    pub started_at: Instant,
    pub messages: Vec<ChatMessage>,
    /// Number of model requests attempted, including failed and finalization requests.
    pub round: u32,
    pub output_items: Vec<KernelRunItem>,
    pub usage: TokenUsage,
    pub last_model_usage: TokenUsage,
    pub reasoning_log: Vec<String>,
    pub tool_call_log: Vec<ToolCallRecord>,
    pub tool_result_log: Vec<ToolResultLog>,
    pub(crate) retrieved_memories: Vec<talos_types::MemoryInfo>,
    pub tool_call_count: usize,
    pub tool_result_count: usize,
    pub tool_error_count: usize,
    pub pending_user_action: Option<PendingUserActionRequest>,
    pub final_answer_streamed: bool,
    pub execution_summary_streamed: bool,
    pub elapsed_duration_ms: u64,
    pub active_turn_attachment_tokens: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ForcedFinalizationCause {
    RepeatedReadOnlyInvestigation,
    EmptyFinalResponseAfterTools,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolCallFingerprint {
    pub tool_name: String,
    pub canonical_arguments: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReadOnlyRoundFingerprint {
    pub calls: Vec<ToolCallFingerprint>,
}

#[derive(Debug, Clone, Default)]
pub struct ToolLoopGuardState {
    pub last_read_only_round: Option<ReadOnlyRoundFingerprint>,
    pub consecutive_equivalent_read_only_rounds: u32,
}

impl GeneralTurnLoopState {
    pub fn new(prepared: &PreparedGeneralTurn) -> Self {
        Self {
            started_at: Instant::now(),
            messages: Vec::new(),
            round: 0,
            output_items: Vec::new(),
            usage: prepared.maintenance_usage.clone(),
            last_model_usage: TokenUsage::default(),
            reasoning_log: Vec::new(),
            tool_call_log: Vec::new(),
            tool_result_log: Vec::new(),
            retrieved_memories: Vec::new(),
            tool_call_count: 0,
            tool_result_count: 0,
            tool_error_count: 0,
            pending_user_action: None,
            final_answer_streamed: false,
            execution_summary_streamed: false,
            elapsed_duration_ms: 0,
            active_turn_attachment_tokens: 0,
            browser_uploads: Vec::new(),
        }
    }

    pub fn restore_execution_metrics(&mut self, metrics: &TurnExecutionMetrics) {
        self.round = metrics.model_rounds;
        self.tool_call_count = metrics.tool_calls as usize;
        self.tool_result_count =
            metrics.tool_successes.saturating_add(metrics.tool_errors) as usize;
        self.tool_error_count = metrics.tool_errors as usize;
        self.usage = metrics.usage.clone();
        self.elapsed_duration_ms = metrics.duration_ms.unwrap_or_default();
    }
}

#[derive(Debug, Clone)]
pub struct GeneralTurnStepRequest {
    pub trajectory: Option<Arc<dyn crate::trajectory::KernelTrajectoryRecorder>>,
    pub round: u32,
    pub call_mode: KernelModelCallMode,
    pub model: String,
    pub max_tokens: Option<u32>,
    pub messages: Vec<ChatMessage>,
    pub tool_definitions: Vec<ToolDefinition>,
    pub parallel_tool_calls: bool,
    pub reasoning_effort: Option<ReasoningEffort>,
    pub speed: ModelSpeed,
    pub pre_final_execution_summary: Option<String>,
    pub stream_tx: Option<mpsc::Sender<AgentKernelEvent>>,
    pub streaming_tool_execution: Option<StreamingToolExecutionConfig>,
}

#[derive(Debug, Clone, Default)]
pub struct GeneralTurnSkillOptions {
    pub publication_available: bool,
    pub selected: Vec<SkillSelector>,
    pub roots: Option<SkillRoots>,
}

impl GeneralTurnStepRequest {
    pub fn into_chat_request(self) -> ChatRequest {
        let mut builder = ChatRequest::builder()
            .messages(self.messages)
            .model(self.model);

        if let Some(max_tokens) = self.max_tokens {
            builder = builder.max_tokens(max_tokens);
        }

        if !self.tool_definitions.is_empty() {
            builder = builder
                .tools(self.tool_definitions)
                .tool_choice(ToolChoice::Auto)
                .parallel_tool_calls(self.parallel_tool_calls);
        }

        builder = builder.reasoning_effort(self.reasoning_effort);

        builder = builder.speed(self.speed);

        builder.build()
    }
}

#[derive(Debug, Clone)]
pub struct GeneralTurnStepResult {
    pub text: String,
    pub reasoning: ReasoningOutput,
    pub tool_calls: Vec<FunctionCall>,
    pub streamed_tool_outputs: Vec<ToolExecutionOutput>,
    pub model_finish_reason: ModelFinishReason,
    pub output_items: Vec<KernelRunItem>,
    pub usage: TokenUsage,
    pub final_answer_streamed: bool,
    pub execution_summary_streamed: bool,
    pub disposition: GeneralTurnStepDisposition,
}

#[derive(Clone)]
pub struct StreamingToolExecutionConfig {
    pub execution_mode: ToolExecutionMode,
    pub max_parallelism: usize,
    pub execution_context: ToolExecutionContext,
    pub tool_registry: Arc<dyn ToolExecutorPort>,
}

impl fmt::Debug for StreamingToolExecutionConfig {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("StreamingToolExecutionConfig")
            .field("execution_mode", &self.execution_mode)
            .field("max_parallelism", &self.max_parallelism)
            .field("execution_context", &self.execution_context)
            .field("tool_registry", &"<dyn ToolExecutorPort>")
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct GeneralTurnToolBatch {
    pub output_items: Vec<KernelRunItem>,
    pub tool_messages: Vec<ChatMessage>,
    pub pending_user_action: Option<PendingUserActionRequest>,
    pub logs: Vec<ToolResultLog>,
    pub error_count: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct PendingUserActionRequest {
    pub action_id: String,
    pub tool_name: String,
    pub call_id: String,
    pub arguments: Value,
    pub params: UserActionParams,
    pub sandbox_request_fingerprint: Option<String>,
    pub reasoning_continuation: Option<ReasoningContinuation>,
    pub tool_calls: Vec<FunctionCall>,
    pub tool_messages: Vec<ChatMessage>,
    pub deferred_tool_calls: Vec<FunctionCall>,
    pub deferred_inputs: Vec<crate::UserInput>,
}

#[derive(Debug, Clone)]
pub struct ToolResultLog {
    pub(crate) call_id: String,
    pub(crate) tool: String,
    pub(crate) is_error: bool,
}
