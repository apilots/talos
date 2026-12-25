use serde::{Deserialize, Serialize};
use std::collections::hash_map::DefaultHasher;
use std::collections::BTreeSet;
use std::hash::{Hash, Hasher};
use std::path::PathBuf;
use talos_config::{
    default_timezone, AgentKernelPromptConfig, ReservedOutputPolicy, ToolsRuntimeConfig,
};
use talos_error::{TalosError, TalosResult};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TalosMessageRole {
    User,
    Assistant,
    System,
}

/// Source identity shared by the bounded history view and its consumers.
/// Prompt rendering uses only the content of each entry.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionPromptEntryHeader {
    pub id: String,
    pub turn_id: String,
    pub completed_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionPromptMessage {
    pub header: SessionPromptEntryHeader,
    pub role: TalosMessageRole,
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionToolResultContext {
    pub header: SessionPromptEntryHeader,
    pub tool_name: String,
    pub content: String,
    pub is_error: bool,
    pub truncated: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionToolExchangeOutcome {
    Succeeded,
    Failed,
    Pending,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionToolExchangeContext {
    pub header: SessionPromptEntryHeader,
    pub call_id: String,
    pub tool_name: String,
    pub arguments_preview: String,
    pub outcome: SessionToolExchangeOutcome,
    pub output_preview: Option<String>,
    pub output_truncated: bool,
}

/// Bounded structured working memory persisted alongside a session summary.
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionWorkingMemory {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub original_request: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub done: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub in_progress: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub not_done: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub promised: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting_on: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub first_next_action: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hard_facts: Vec<String>,
}

impl SessionWorkingMemory {
    pub const MAX_SCALAR_CHARS: usize = 320;
    pub const MAX_LIST_ITEMS: usize = 8;
    pub const MAX_ITEM_CHARS: usize = 200;

    pub fn is_empty(&self) -> bool {
        self.original_request.is_none()
            && self.done.is_empty()
            && self.in_progress.is_empty()
            && self.not_done.is_empty()
            && self.promised.is_empty()
            && self.waiting_on.is_empty()
            && self.first_next_action.is_none()
            && self.hard_facts.is_empty()
    }

    /// Trims, deduplicates, and bounds all fields to prevent prompt bloat.
    /// Returns `None` when no non-empty working memory remains.
    pub fn normalized(self) -> Option<Self> {
        let normalized = Self {
            original_request: self
                .original_request
                .and_then(|value| normalize_working_memory_text(&value, Self::MAX_SCALAR_CHARS)),
            done: normalize_working_memory_list(self.done),
            in_progress: normalize_working_memory_list(self.in_progress),
            not_done: normalize_working_memory_list(self.not_done),
            promised: normalize_working_memory_list(self.promised),
            waiting_on: normalize_working_memory_list(self.waiting_on),
            first_next_action: self
                .first_next_action
                .and_then(|value| normalize_working_memory_text(&value, Self::MAX_SCALAR_CHARS)),
            hard_facts: normalize_working_memory_list(self.hard_facts),
        };
        (!normalized.is_empty()).then_some(normalized)
    }
}

fn normalize_working_memory_text(value: &str, max_chars: usize) -> Option<String> {
    let collapsed = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if collapsed.is_empty() {
        return None;
    }
    if collapsed.chars().count() <= max_chars {
        return Some(collapsed);
    }
    if max_chars <= 3 {
        return Some(collapsed.chars().take(max_chars).collect());
    }
    let prefix = collapsed.chars().take(max_chars - 3).collect::<String>();
    Some(format!("{prefix}..."))
}

fn normalize_working_memory_list(items: Vec<String>) -> Vec<String> {
    let mut normalized = Vec::with_capacity(items.len().min(SessionWorkingMemory::MAX_LIST_ITEMS));
    for item in items {
        let Some(entry) =
            normalize_working_memory_text(&item, SessionWorkingMemory::MAX_ITEM_CHARS)
        else {
            continue;
        };
        if normalized.iter().any(|existing| existing == &entry) {
            continue;
        }
        normalized.push(entry);
        if normalized.len() == SessionWorkingMemory::MAX_LIST_ITEMS {
            break;
        }
    }
    normalized
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionPromptSummary {
    pub id: String,
    pub covers_until_seq: u64,
    pub source_turn_count: usize,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub working_memory: Option<SessionWorkingMemory>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SessionPromptContext {
    pub summaries: Vec<SessionPromptSummary>,
    pub recent_messages: Vec<SessionPromptMessage>,
    pub recent_tool_results: Vec<SessionToolResultContext>,
    pub recent_tool_exchanges: Vec<SessionToolExchangeContext>,
}

/// Inclusive canonical turn sequence already covered by session compaction.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct CompactPromptCursor {
    pub covers_until_seq: u64,
}

pub use talos_types::tool_prompt::ToolSelectionPhase as PromptPhase;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PromptMode {
    #[default]
    Full,
    Minimal,
    None,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum DynamicTrimPolicy {
    #[default]
    TrimToBudget,
    PreserveAll,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum PlannerMode {
    None,
    #[default]
    BuiltIn,
}

impl PlannerMode {
    pub(crate) fn parse(value: &str) -> TalosResult<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "none" => Ok(Self::None),
            "built_in" => Ok(Self::BuiltIn),
            other => Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("invalid planner mode: {}", other),
            )),
        }
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::BuiltIn => "built_in",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum WorkspaceBootstrapFileKind {
    Agents,
    Identity,
}

impl WorkspaceBootstrapFileKind {
    pub(crate) fn workspace_files() -> &'static [Self] {
        &[Self::Identity]
    }

    pub(crate) fn project_files() -> &'static [Self] {
        &[Self::Agents]
    }

    pub(crate) fn file_name(self) -> &'static str {
        match self {
            Self::Agents => "AGENTS.md",
            Self::Identity => "IDENTITY.md",
        }
    }

    pub(crate) fn should_load_in_mode(
        self,
        mode: PromptMode,
        prompt_config: &AgentKernelPromptConfig,
    ) -> bool {
        let include_by_kind = match self {
            Self::Agents => prompt_config.bootstrap.include_agents,
            Self::Identity => prompt_config.bootstrap.include_identity,
        };
        if !include_by_kind {
            return false;
        }
        match mode {
            PromptMode::Full => true,
            PromptMode::Minimal => matches!(self, Self::Agents),
            PromptMode::None => false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct WorkspaceBootstrapFile {
    pub kind: WorkspaceBootstrapFileKind,
    pub scope: BootstrapFileScope,
    pub path: PathBuf,
    pub content: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BootstrapFileScope {
    Workspace,
    ProjectRoot,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptSectionKind {
    IdentityCore,
    EvidenceToolingPolicy,
    ToolChoicePriority,
    RequestedToolPreferenceTemplate,
    RequestedToolPreferenceHint,
    FailureRecoveryPolicy,
    ExpandedToolCatalog,
    SkillCatalog,
    ActiveSkillInstructions,
    TaskProtocolLibrary,
    CommunicationPolicy,
    UserWorkspaceMemoryPolicy,
    PlanningInstruction,
    BootstrapIdentity,
    BootstrapAgents,
    UserWorkspaceMemory,
    RecentTaskContinuity,
    SessionSummary,
    RecentMessages,
    RecentToolHistory,
    RecentToolOutputs,
    RetrievedMemories,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum BudgetTier {
    Critical,
    Important,
    Supplemental,
}

/// Prompt-owned state of the dynamic User Workspace Memory file.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UserWorkspaceMemoryPromptFileState {
    Missing,
    Valid,
    Invalid,
}

impl UserWorkspaceMemoryPromptFileState {
    pub(crate) const fn as_str(self) -> &'static str {
        match self {
            Self::Missing => "missing",
            Self::Valid => "valid",
            Self::Invalid => "invalid",
        }
    }
}

/// Bounded dynamic input supplied by the Agent assembly layer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserWorkspaceMemoryPromptContext {
    pub file_state: UserWorkspaceMemoryPromptFileState,
    pub version_token: Option<String>,
    pub content: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum SectionCacheScope {
    StaticPrefixEligible,
    WorkspaceStable,
    #[default]
    DynamicOnly,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionPlacement {
    StaticPrefixRequired,
    DynamicSuffixRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionEnvelopePolicy {
    PlainTextRequired,
    XmlEnvelopeRequired,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RegionPriority {
    Highest,
    High,
    MediumHigh,
    Medium,
    MediumLow,
    Low,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptSection {
    pub kind: PromptSectionKind,
    pub payload: String,
    pub role: Option<TalosMessageRole>,
    pub estimated_tokens: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BootstrapFileDiagnostic {
    pub kind: WorkspaceBootstrapFileKind,
    pub path: PathBuf,
    pub raw_chars: usize,
    pub injected_chars: usize,
    pub truncated: bool,
    pub missing: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptDiagnostics {
    pub mode: PromptMode,
    pub included_sections: Vec<PromptSectionKind>,
    pub dropped_sections: Vec<PromptSectionKind>,
    pub bootstrap_files: Vec<BootstrapFileDiagnostic>,
    pub total_estimated_tokens: usize,
    pub static_estimated_tokens: usize,
    pub dynamic_estimated_tokens: usize,
    pub window_usage: PromptWindowUsage,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub session_history_compaction: Option<SessionHistoryCompaction>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptAssembly {
    pub static_prefix_sections: Vec<PromptSection>,
    pub dynamic_suffix_sections: Vec<PromptSection>,
    pub request_context_injection: RequestContextInjection,
    pub user_input: String,
    pub diagnostics: PromptDiagnostics,
    pub cache_state: PromptCacheState,
}

impl PromptAssembly {
    /// Append trusted, uncached request metadata and account for its own increment.
    /// Fresh assembly/rebuild callers preserve all existing runtime context.
    pub fn append_runtime_context(&mut self, context: &str) -> TalosResult<()> {
        if context.trim().is_empty() {
            return Ok(());
        }
        let existing = self
            .request_context_injection
            .appended_system_context
            .as_deref()
            .unwrap_or_default();
        if existing
            .strip_suffix(context)
            .is_some_and(|prefix| prefix.is_empty() || prefix.ends_with("\n\n"))
        {
            return Ok(());
        }
        let next = if existing.is_empty() {
            context.to_owned()
        } else {
            format!("{existing}\n\n{context}")
        };
        let increment = crate::budget::estimate_text_tokens(&next)
            .saturating_sub(crate::budget::estimate_text_tokens(existing));
        let add = |value: usize| {
            value.checked_add(increment).ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ContextWindowExceeded,
                    "Runtime context token estimate overflow.",
                )
            })
        };
        let diagnostics = &mut self.diagnostics;
        diagnostics.dynamic_estimated_tokens = add(diagnostics.dynamic_estimated_tokens)?;
        diagnostics.total_estimated_tokens = add(diagnostics.total_estimated_tokens)?;
        let window = &mut diagnostics.window_usage;
        window.dynamic_suffix_tokens = add(window.dynamic_suffix_tokens)?;
        window.total_tokens = add(window.total_tokens)?;
        window.within_effective_budget =
            !window.window_resolved || window.total_tokens <= window.effective_prompt_budget;
        self.request_context_injection.appended_system_context = Some(next);
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RequestContextInjection {
    pub appended_system_context: Option<String>,
    pub prepended_user_context_message: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptBlockKind {
    Attribution,
    StaticPrefix,
    DynamicSuffix,
    AppendedSystemContext,
    PrependedUserContextMessage,
    UserInput,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptBlockCacheScope {
    StablePrefix,
    ScopedReusable,
    NoCache,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptBlock {
    pub kind: PromptBlockKind,
    pub text: String,
    pub cache_scope: PromptBlockCacheScope,
    /// Process-local origin retained while sections become model messages.
    #[serde(skip)]
    pub input_origin: Option<talos_llm_provider::MessageInputOrigin>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PromptCacheBreakReason {
    PromptVersionChanged,
    ToolCatalogChanged,
    BootstrapChanged,
    ModelChanged,
    ManualClear,
    ManualCompact,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct PromptCacheState {
    pub prompt_version: String,
    pub static_prefix_fingerprint: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bootstrap_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_catalog_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model_fingerprint: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_break_reason: Option<PromptCacheBreakReason>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityAnswerMode {
    CodeFirst,
    DocumentationFirst,
    DirectAnswer,
    Mixed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContinuityToolOutcome {
    Success,
    Failure,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContinuityToolSummary {
    pub tool_name: String,
    pub outcome: ContinuityToolOutcome,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VerifiedPathEvidence {
    pub path: String,
    pub source_tool: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct SessionContinuity {
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub recent_goal: String,
    #[serde(default)]
    pub verified_paths: Vec<VerifiedPathEvidence>,
    #[serde(default)]
    pub tool_summaries: Vec<ContinuityToolSummary>,
    #[serde(default)]
    pub pending_tasks: Vec<String>,
    #[serde(default)]
    pub recent_unhelpful_patterns: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub recent_answer_mode: Option<ContinuityAnswerMode>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub last_failure: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub suggested_next_step: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct PromptWarningState {
    #[serde(default)]
    pub seen_warning_keys: BTreeSet<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
pub struct PromptWindowUsage {
    pub window_resolved: bool,
    pub context_window: usize,
    pub reserved_output_tokens: usize,
    pub compaction_buffer_tokens: usize,
    pub effective_prompt_budget: usize,
    pub static_prefix_tokens: usize,
    pub dynamic_suffix_tokens: usize,
    pub total_tokens: usize,
    pub within_effective_budget: bool,
    pub cache_read_input_tokens: Option<u32>,
    pub cache_creation_input_tokens: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CompactionTrimUnitKind {
    HistoryTurn,
    OldToolOutput,
    OldAssistantToolExchange,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionHistoryCompactionTrigger {
    ThresholdExceeded,
    HardThresholdExceeded,
    BudgetExceeded,
    HistorySectionsDropped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionHistoryCompactionOutcome {
    Applied,
    RejectedMissingSummary,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionHistoryCompaction {
    pub trigger: SessionHistoryCompactionTrigger,
    pub outcome: SessionHistoryCompactionOutcome,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covers_from_seq: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub covers_until_seq: Option<u64>,
    pub pre_compaction_total_tokens: usize,
    pub post_compaction_total_tokens: usize,
    pub recent_messages_before: usize,
    pub recent_messages_after: usize,
    pub summary_sections_after: usize,
    pub trimmed_context_unit_count: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub trimmed_context_unit_kind: Option<CompactionTrimUnitKind>,
    pub fallback_section_drop_applied: bool,
    pub compaction_request_count: u32,
    pub compaction_input_tokens: u32,
    pub compaction_output_tokens: u32,
    pub compaction_total_tokens: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_cache_creation_input_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_cache_read_input_tokens: Option<u32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub compaction_reasoning_tokens: Option<u32>,
}

impl PromptWindowUsage {
    pub fn resolve(
        prompt_config: &AgentKernelPromptConfig,
        context_window: usize,
        static_prefix_tokens: usize,
        dynamic_suffix_tokens: usize,
    ) -> Self {
        let reserved_output_tokens = resolve_reserved_output_tokens(
            &prompt_config.window.reserved_output_tokens,
            context_window,
        );
        let compaction_buffer_tokens = resolve_compaction_buffer_tokens(
            prompt_config.window.compaction_buffer_tokens,
            context_window,
        );
        let total_tokens = static_prefix_tokens + dynamic_suffix_tokens;
        let effective_prompt_budget = context_window
            .saturating_sub(reserved_output_tokens)
            .saturating_sub(compaction_buffer_tokens);
        let window_resolved = context_window > 0;

        Self {
            window_resolved,
            context_window,
            reserved_output_tokens,
            compaction_buffer_tokens,
            effective_prompt_budget,
            static_prefix_tokens,
            dynamic_suffix_tokens,
            total_tokens,
            within_effective_budget: !window_resolved || total_tokens <= effective_prompt_budget,
            cache_read_input_tokens: None,
            cache_creation_input_tokens: None,
        }
    }
}

fn resolve_compaction_buffer_tokens(
    configured_buffer_tokens: usize,
    context_window: usize,
) -> usize {
    if context_window == 0 {
        return configured_buffer_tokens;
    }

    configured_buffer_tokens.min(context_window / 4)
}

fn resolve_reserved_output_tokens(policy: &ReservedOutputPolicy, context_window: usize) -> usize {
    match policy {
        ReservedOutputPolicy::UseModelDefault => derive_reserved_output_tokens(context_window),
        ReservedOutputPolicy::Fixed { tokens } => *tokens,
        ReservedOutputPolicy::Ratio {
            numerator,
            denominator,
        } => {
            if *denominator == 0 {
                0
            } else {
                context_window.saturating_mul(*numerator as usize) / (*denominator as usize)
            }
        }
    }
}

fn derive_reserved_output_tokens(context_window: usize) -> usize {
    if context_window == 0 {
        return 0;
    }

    (context_window / 8).clamp(1_024, 8_192).min(context_window)
}

/// Prompt context loading policy.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptLoadPolicy {
    #[serde(default)]
    pub compact_cursor: Option<CompactPromptCursor>,
    pub include_session_summary: bool,
    pub include_recent_messages: bool,
    pub include_recent_tool_history: bool,
    pub include_recent_tool_outputs: bool,
    pub session_recent_limit: usize,
    pub session_recent_max_chars: usize,
    pub recent_tool_history_limit: usize,
    pub recent_tool_history_max_chars: usize,
    pub recent_tool_outputs_limit: usize,
    pub recent_tool_outputs_max_chars: usize,
    pub session_summary_recent_count: usize,
    pub session_summary_max_chars: usize,
    pub unified_recent_limit: usize,
}

impl Default for PromptLoadPolicy {
    fn default() -> Self {
        Self {
            compact_cursor: None,
            include_session_summary: true,
            include_recent_messages: true,
            include_recent_tool_history: true,
            include_recent_tool_outputs: true,
            session_recent_limit: 24,
            session_recent_max_chars: 4_000,
            recent_tool_history_limit: 8,
            recent_tool_history_max_chars: 600,
            recent_tool_outputs_limit: 8,
            recent_tool_outputs_max_chars: 2_000,
            session_summary_recent_count: 2,
            session_summary_max_chars: 1_200,
            unified_recent_limit: 10,
        }
    }
}

/// Prompt build configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PromptBuildConfig {
    pub load_policy: PromptLoadPolicy,
    #[serde(default)]
    pub workspace_dir: String,
    pub prompt: AgentKernelPromptConfig,
    pub tools: ToolsRuntimeConfig,
    #[serde(default = "default_timezone")]
    pub timezone: String,
}

impl Default for PromptBuildConfig {
    fn default() -> Self {
        Self {
            load_policy: PromptLoadPolicy::default(),
            workspace_dir: String::new(),
            prompt: AgentKernelPromptConfig::default(),
            tools: ToolsRuntimeConfig::default(),
            timezone: default_timezone(),
        }
    }
}

impl PromptSection {
    pub fn is_required(&self) -> bool {
        crate::regions::region_template(self.kind).required
    }

    pub fn cache_scope(&self) -> SectionCacheScope {
        crate::regions::region_template(self.kind).cache_scope
    }

    pub fn tier(&self) -> BudgetTier {
        crate::regions::region_template(self.kind).tier
    }

    pub fn placement(&self) -> RegionPlacement {
        crate::regions::region_template(self.kind).placement
    }

    pub fn envelope_policy(&self) -> RegionEnvelopePolicy {
        crate::regions::region_template(self.kind).envelope_policy
    }

    pub fn title(&self) -> &'static str {
        crate::regions::region_template(self.kind).title
    }

    pub fn framing_prompt(&self) -> &'static str {
        crate::regions::region_template(self.kind).framing_prompt
    }

    pub fn stable_name(&self) -> &'static str {
        crate::regions::region_template(self.kind).stable_name
    }

    pub fn region_role(&self) -> &'static str {
        crate::regions::region_template(self.kind).role
    }

    pub fn priority(&self) -> RegionPriority {
        crate::regions::region_template(self.kind).priority
    }
}

impl PromptBlockCacheScope {
    pub fn is_cacheable(self) -> bool {
        !matches!(self, Self::NoCache)
    }
}

impl RegionPriority {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Highest => "highest",
            Self::High => "high",
            Self::MediumHigh => "medium_high",
            Self::Medium => "medium",
            Self::MediumLow => "medium_low",
            Self::Low => "low",
        }
    }
}

pub fn compute_prompt_fingerprint(parts: &[&str]) -> String {
    let mut hasher = DefaultHasher::new();
    for part in parts {
        part.hash(&mut hasher);
    }
    format!("{:016x}", hasher.finish())
}

pub fn determine_prompt_cache_break_reason(
    previous: &PromptCacheState,
    current: &PromptCacheState,
) -> Option<PromptCacheBreakReason> {
    if previous.prompt_version != current.prompt_version {
        return Some(PromptCacheBreakReason::PromptVersionChanged);
    }
    if previous.model_fingerprint != current.model_fingerprint {
        return Some(PromptCacheBreakReason::ModelChanged);
    }
    if previous.bootstrap_fingerprint != current.bootstrap_fingerprint {
        return Some(PromptCacheBreakReason::BootstrapChanged);
    }
    if previous.tool_catalog_fingerprint != current.tool_catalog_fingerprint {
        return Some(PromptCacheBreakReason::ToolCatalogChanged);
    }
    if previous.static_prefix_fingerprint != current.static_prefix_fingerprint {
        return Some(PromptCacheBreakReason::PromptVersionChanged);
    }
    None
}
