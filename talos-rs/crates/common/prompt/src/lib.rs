//! Talos Prompt - Prompt Template Engine
//!
//! This crate exposes a thin facade over the prompt assembly modules.

mod assembler;
mod bootstrap;
mod budget;
mod builder;
mod context;
mod diagnostics;
mod manager;
mod memory;
pub mod presets;
mod regions;
mod renderer;
mod sandbox_labels;
mod template;
mod types;
mod working_memory;

#[cfg(test)]
mod tests;

pub use assembler::build_skill_injection_payload;
pub use builder::{
    render_prompt_assembly, render_prompt_blocks, render_retrieved_memories, PromptBuilder,
};
pub use context::PromptContext;
pub use manager::PromptManager;
pub use memory::load_user_workspace_memory;
pub use regions::{
    bootstrap_section_kind, region_template, PromptSectionTemplate, PROMPT_ARCHITECTURE_VERSION,
};
pub use template::PromptTemplate;
pub use types::{
    compute_prompt_fingerprint, determine_prompt_cache_break_reason, BootstrapFileDiagnostic,
    BootstrapFileScope, BudgetTier, CompactPromptCursor, CompactionTrimUnitKind,
    ContinuityAnswerMode, ContinuityToolOutcome, ContinuityToolSummary, DynamicTrimPolicy,
    PlannerMode, PromptAssembly, PromptBlock, PromptBlockCacheScope, PromptBlockKind,
    PromptBuildConfig, PromptCacheBreakReason, PromptCacheState, PromptDiagnostics,
    PromptLoadPolicy, PromptMode, PromptPhase, PromptSection, PromptSectionKind,
    PromptWarningState, PromptWindowUsage, RegionEnvelopePolicy, RegionPlacement, RegionPriority,
    RequestContextInjection, SectionCacheScope, SessionContinuity, SessionHistoryCompaction,
    SessionHistoryCompactionOutcome, SessionHistoryCompactionTrigger, SessionPromptContext,
    SessionPromptEntryHeader, SessionPromptMessage, SessionPromptSummary,
    SessionToolExchangeContext, SessionToolExchangeOutcome, SessionToolResultContext,
    TalosMessageRole, UserWorkspaceMemoryPromptContext, UserWorkspaceMemoryPromptFileState,
    VerifiedPathEvidence, WorkspaceBootstrapFile, WorkspaceBootstrapFileKind,
};
pub use working_memory::SessionWorkingMemory;
