use super::dream_memory_prompt::{
    date_for_timestamp, formation_user_prompt, DreamMemoryFormationMode,
    DREAM_MEMORY_FORMATION_PROMPT,
};
use super::*;
use talos_llm_provider::Usage;

pub(super) fn validate_memory_candidates(
    candidates: &[talos_memory::MemoryCandidate],
) -> TalosResult<()> {
    if candidates.len() > 8
        || candidates.iter().any(|candidate| {
            candidate.title.trim().is_empty()
                || candidate.body.trim().is_empty()
                || candidate.title.chars().count() > 160
                || candidate.body.chars().count() > 1_000
        })
    {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "memory candidates are invalid".to_string(),
        ));
    }
    Ok(())
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryFormationReport {
    pub request_count: u32,
    pub input_tokens: u32,
    pub output_tokens: u32,
    pub total_tokens: u32,
    pub reasoning_tokens: Option<u32>,
    pub covers_from_seq: Option<u64>,
    pub covers_until_seq: Option<u64>,
    pub trimmed_context_unit_count: u32,
    pub trimmed_context_unit_kind: Option<CompactionTrimUnitKind>,
    pub cache_creation_input_tokens: Option<u32>,
    pub cache_read_input_tokens: Option<u32>,
}

impl MemoryFormationReport {
    pub(super) fn record_usage(&mut self, usage: &Usage) {
        self.request_count = self.request_count.saturating_add(1);
        self.input_tokens = self.input_tokens.saturating_add(usage.prompt_tokens);
        self.output_tokens = self.output_tokens.saturating_add(usage.completion_tokens);
        self.total_tokens = self.total_tokens.saturating_add(usage.total_tokens);
        self.reasoning_tokens = sum_optional_tokens(self.reasoning_tokens, usage.reasoning_tokens);
        self.cache_creation_input_tokens = sum_optional_tokens(
            self.cache_creation_input_tokens,
            usage.cache_creation_input_tokens,
        );
        self.cache_read_input_tokens =
            sum_optional_tokens(self.cache_read_input_tokens, usage.cache_read_input_tokens);
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct MemoryCompactionPolicy {
    pub compact_input_budget_tokens: Option<usize>,
}

impl MemoryCompactionPolicy {
    pub const fn for_compaction() -> Self {
        Self {
            compact_input_budget_tokens: None,
        }
    }

    /// Apply the existing model-derived input budget to explicit and automatic
    /// compaction alike; an unknown context window retains the unbounded policy.
    pub fn for_model_compaction(model: &talos_types::ModelInfo) -> Self {
        Self::for_compaction().with_compaction_input_budget_tokens(
            super::prepare_compaction::resolve_compaction_input_budget_tokens(model),
        )
    }

    pub const fn with_compaction_input_budget_tokens(mut self, budget: Option<usize>) -> Self {
        self.compact_input_budget_tokens = budget;
        self
    }
}

/// Stable inputs shared by compaction and daily long-term memory formation.
pub struct MemoryFormationParams<'a> {
    /// Session whose persisted transcript is processed.
    pub session_id: &'a str,
    /// Agent that produced new canonical Dream Memory content.
    pub producer_agent_id: &'a str,
    /// Long-term memory write boundary.
    pub dream_memory_store: &'a dyn DreamMemoryFormationStore,
    /// User-scoped long-term memory destination.
    pub memory_scope: &'a MemoryScope,
    /// Provider-private Session summary boundary.
    pub session_artifact_store: &'a dyn crate::KernelSessionArtifactStore,
    /// Bounded canonical Session history projected for Kernel prompt use.
    pub session_prompt_context_source: &'a dyn crate::SessionPromptContextSource,
    /// Persisted memory cursor boundary.
    pub memory_progress_store: &'a dyn crate::KernelMemoryProgressStore,
    /// Resolved per-user Kernel configuration.
    pub kernel_config: &'a AgentKernelConfig,
}

impl MemoryFormationParams<'_> {
    pub(super) fn history_window(
        &self,
        compact_cursor: Option<talos_prompt::CompactPromptCursor>,
        recent_tool_results_limit: usize,
        exclude_delivery_inputs: bool,
    ) -> SessionPromptContextConfig {
        let policy = &self.kernel_config.compaction;
        SessionPromptContextConfig {
            source_message_limit: None,
            compact_cursor,
            recent_window: SessionPromptRecentWindow::OldestUncovered,
            recent_messages_limit: policy.source_recent_messages_limit,
            recent_tool_results_limit,
            tool_output_max_chars: policy.tool_output_max_chars,
            recent_tool_exchanges_limit: policy.source_recent_tool_exchanges_limit,
            tool_exchange_max_chars: policy.tool_exchange_max_chars,
            include_summary: false,
            summary_recent_count: 0,
            summary_max_chars: 0,
            exclude_delivery_inputs,
        }
    }

    /// Advance the persisted cursor only after the corresponding write succeeds.
    pub(super) async fn commit_memory(
        &self,
        snapshot: &talos_memory::DreamMemoryDaySnapshot,
        previous: u64,
        coverage: CompactSummaryCoverage,
        candidates: Vec<talos_memory::MemoryCandidate>,
    ) -> TalosResult<()> {
        let producer = talos_memory::MemoryAgentId::parse(self.producer_agent_id.to_string())
            .map_err(|error| {
                TalosError::internal_with_source(
                    "invalid producer Agent id; technical details were withheld.",
                    error,
                )
            })?;
        self.dream_memory_store
            .write(
                self.memory_scope,
                talos_memory::DreamMemoryWriteRequest::from_snapshot(
                    snapshot,
                    producer,
                    MemoryWriteBatch {
                        session_id: self.session_id.to_string(),
                        occurred_at: coverage.occurred_at,
                        source_from_seq: coverage.covers_from_seq,
                        source_until_seq: coverage.covers_until_seq,
                        candidates,
                    },
                ),
            )
            .await?;
        self.memory_progress_store
            .advance_processed_until_event_seq(self.session_id, previous, coverage.covers_until_seq)
            .await?;
        Ok(())
    }
}

// Declaration order is the stable tie-breaker for equal timestamps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum CompactableTranscriptUnitKind {
    HistoryTurn,
    ToolExchange,
    ToolResult,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct CompactableTranscriptUnit<'a> {
    kind: CompactableTranscriptUnitKind,
    header: &'a crate::SessionPromptEntryHeader,
    rendered: String,
}

impl CompactableTranscriptUnit<'_> {
    pub(super) fn is_history_turn(&self) -> bool {
        self.kind == CompactableTranscriptUnitKind::HistoryTurn
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) struct CompactSummaryCoverage {
    pub(super) covers_from_seq: u64,
    pub(super) covers_until_seq: u64,
    pub(super) source_turn_count: usize,
    pub(super) occurred_at: i64,
}

fn render_summary_body(summary: &CompactionMemoryOutput) -> String {
    let mut out = String::new();
    let sections = [
        ("**Facts:**", &summary.facts),
        ("**Preferences:**", &summary.preferences),
        ("**Open Tasks:**", &summary.open_tasks),
        ("**Risks:**", &summary.risks),
    ];
    for (heading, items) in sections {
        if items.is_empty() {
            continue;
        }
        out.push_str(heading);
        out.push('\n');
        for item in items {
            out.push_str("- ");
            out.push_str(item.trim());
            out.push('\n');
        }
        out.push('\n');
    }
    out.trim().to_string()
}

fn render_session_summary_content(summary: &CompactionMemoryOutput) -> String {
    let mut out = String::new();
    out.push_str("Title: ");
    out.push_str(summary.title.trim());
    out.push_str("\n\n");
    let body = render_summary_body(summary);
    out.push_str(body.trim());
    out.trim().to_string()
}

fn render_transcript_line(message: &crate::SessionPromptMessage) -> Option<String> {
    let text = message.text.trim();
    if text.is_empty() {
        return None;
    }
    Some(match message.role {
        SessionPromptMessageRole::User => format!("User: {}", text),
        SessionPromptMessageRole::Assistant => format!("Assistant: {}", text),
        SessionPromptMessageRole::System => format!("System: {}", text),
    })
}

fn render_tool_result_line(result: &crate::SessionToolResultContext) -> Option<String> {
    let content = result.content.trim();
    if content.is_empty() {
        return None;
    }

    let status = if result.is_error { "error" } else { "ok" };
    let suffix = if result.truncated { " [truncated]" } else { "" };
    Some(format!(
        "Tool {} result ({status}){suffix}: {}",
        result.tool_name, content
    ))
}

fn render_tool_exchange_line(exchange: &crate::SessionToolExchangeContext) -> Option<String> {
    let arguments = exchange.arguments_preview.trim();
    let output_preview = exchange
        .output_preview
        .as_ref()
        .map(|value| value.trim())
        .filter(|value| !value.is_empty());
    if arguments.is_empty() && output_preview.is_none() {
        return None;
    }

    let outcome = match exchange.outcome {
        SessionToolExchangeOutcome::Succeeded => "ok",
        SessionToolExchangeOutcome::Failed => "error",
        SessionToolExchangeOutcome::Pending => "pending",
    };
    let mut rendered = format!(
        "Tool exchange {} ({outcome}) args: {}",
        exchange.tool_name, arguments
    );
    if let Some(output_preview) = output_preview {
        let suffix = if exchange.output_truncated {
            " [truncated]"
        } else {
            ""
        };
        rendered.push_str(&format!(" | preview{suffix}: {output_preview}"));
    }
    Some(rendered)
}

pub(super) fn estimate_transcript_tokens(text: &str) -> usize {
    let chars = text.chars().count();
    if chars == 0 {
        0
    } else {
        chars.div_ceil(4)
    }
}

pub(super) fn render_transcript(units: &[CompactableTranscriptUnit<'_>]) -> String {
    units
        .iter()
        .map(|unit| unit.rendered.trim())
        .filter(|rendered| !rendered.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

fn build_compactable_transcript_units(
    context: &crate::SessionPromptContext,
) -> Vec<CompactableTranscriptUnit<'_>> {
    let mut units: Vec<CompactableTranscriptUnit<'_>> = Vec::new();
    for message in &context.prompt.recent_messages {
        let Some(rendered) = render_transcript_line(message) else {
            continue;
        };
        if let Some(unit) = units
            .last_mut()
            .filter(|unit| unit.header.turn_id == message.header.turn_id)
        {
            unit.rendered.push('\n');
            unit.rendered.push_str(&rendered);
        } else {
            units.push(CompactableTranscriptUnit {
                kind: CompactableTranscriptUnitKind::HistoryTurn,
                header: &message.header,
                rendered,
            });
        }
    }

    for result in &context.prompt.recent_tool_results {
        let Some(rendered) = render_tool_result_line(result) else {
            continue;
        };
        units.push(CompactableTranscriptUnit {
            kind: CompactableTranscriptUnitKind::ToolResult,
            header: &result.header,
            rendered,
        });
    }

    for exchange in &context.prompt.recent_tool_exchanges {
        let Some(rendered) = render_tool_exchange_line(exchange) else {
            continue;
        };
        units.push(CompactableTranscriptUnit {
            kind: CompactableTranscriptUnitKind::ToolExchange,
            header: &exchange.header,
            rendered,
        });
    }

    units.sort_by_key(|unit| (unit.header.completed_at, unit.kind));
    units
}

pub(super) fn trim_transcript_units_to_budget(
    context: &crate::SessionPromptContext,
    transcript_budget_tokens: usize,
    tool_output_keep_last: usize,
    tool_exchange_keep_last: usize,
) -> (
    Vec<CompactableTranscriptUnit<'_>>,
    usize,
    Option<CompactionTrimUnitKind>,
) {
    let mut units = build_compactable_transcript_units(context);
    if transcript_budget_tokens == 0 {
        return (units, 0, None);
    }

    let mut trimmed_units = 0;
    let mut trimmed_kind = None;
    loop {
        let transcript = render_transcript(&units);
        if estimate_transcript_tokens(&transcript) <= transcript_budget_tokens {
            return (units, trimmed_units, trimmed_kind);
        }

        let tool_result_indexes = units
            .iter()
            .enumerate()
            .filter_map(|(index, unit)| {
                (unit.kind == CompactableTranscriptUnitKind::ToolResult).then_some(index)
            })
            .collect::<Vec<_>>();
        if tool_result_indexes.len() > tool_output_keep_last {
            let index = tool_result_indexes[0];
            units.remove(index);
            trimmed_units += 1;
            trimmed_kind.get_or_insert(CompactionTrimUnitKind::OldToolOutput);
            continue;
        }

        let tool_exchange_indexes = units
            .iter()
            .enumerate()
            .filter_map(|(index, unit)| {
                (unit.kind == CompactableTranscriptUnitKind::ToolExchange).then_some(index)
            })
            .collect::<Vec<_>>();
        if tool_exchange_indexes.len() > tool_exchange_keep_last {
            let index = tool_exchange_indexes[0];
            units.remove(index);
            trimmed_units += 1;
            trimmed_kind.get_or_insert(CompactionTrimUnitKind::OldAssistantToolExchange);
            continue;
        }

        if let Some(index) = units
            .iter()
            .rposition(|unit| unit.kind == CompactableTranscriptUnitKind::HistoryTurn)
        {
            units.remove(index);
            trimmed_units += 1;
            if trimmed_kind.is_none() {
                trimmed_kind = Some(CompactionTrimUnitKind::HistoryTurn);
            }
            continue;
        }

        return (units, trimmed_units, trimmed_kind);
    }
}

pub(super) fn compact_summary_coverage(
    previous_covers_until_seq: u64,
    units: &[CompactableTranscriptUnit<'_>],
    source_turns: &[crate::SessionPromptSourceTurn],
) -> TalosResult<Option<CompactSummaryCoverage>> {
    let retained = units
        .iter()
        .filter(|unit| unit.is_history_turn())
        .map(|unit| &unit.header.turn_id)
        .collect::<std::collections::HashSet<_>>();
    let mut turns = BTreeMap::new();
    for turn in source_turns {
        let sequence = u64::try_from(turn.completed_event_seq)
            .map_err(|_| TalosError::internal("canonical history event sequence is negative"))?;
        if sequence > previous_covers_until_seq {
            turns.insert(sequence, turn);
        }
    }
    // A missing Turn ends the contiguous prefix, even if later entries fit.
    // Omitted delivery Turns advance coverage without entering the transcript.
    let covered = turns
        .into_iter()
        .take_while(|(_, turn)| turn.omitted || retained.contains(&turn.turn_id))
        .collect::<Vec<_>>();
    let non_omitted = covered.iter().filter(|(_, turn)| !turn.omitted).count();
    if non_omitted == 0 {
        return Ok(None);
    }
    let first = covered[0].0;
    let last_non_omitted_occurred_at = covered
        .iter()
        .rev()
        .find(|(_, turn)| !turn.omitted)
        .expect("at least one non-omitted turn")
        .1
        .completed_at;
    let last_seq = covered.last().expect("non-empty covered").0;
    Ok(Some(CompactSummaryCoverage {
        covers_from_seq: first,
        covers_until_seq: last_seq,
        source_turn_count: non_omitted,
        occurred_at: last_non_omitted_occurred_at,
    }))
}

pub(super) fn skipped_omitted_until_seq(
    previous_covers_until_seq: u64,
    source_turns: &[crate::SessionPromptSourceTurn],
) -> TalosResult<Option<u64>> {
    let mut turns = BTreeMap::new();
    for turn in source_turns {
        let sequence = u64::try_from(turn.completed_event_seq)
            .map_err(|_| TalosError::internal("canonical history event sequence is negative"))?;
        if sequence > previous_covers_until_seq {
            turns.insert(sequence, turn);
        }
    }
    Ok(turns
        .into_iter()
        .take_while(|(_, turn)| turn.omitted)
        .map(|(sequence, _)| sequence)
        .last())
}

async fn request_compaction_output(
    session_id: &str,
    selected_model: &str,
    llm_provider: Arc<dyn LlmProvider>,
    transcript: &str,
    snapshot: &talos_memory::DreamMemoryDaySnapshot,
) -> TalosResult<(CompactionMemoryOutput, Usage)> {
    let response = llm_provider
        .chat(
            ChatRequest::builder()
                .model(selected_model.to_string())
                .messages(vec![
                    ChatMessage::system(DREAM_MEMORY_FORMATION_PROMPT),
                    ChatMessage::user(formation_user_prompt(
                        DreamMemoryFormationMode::Compaction,
                        transcript,
                        snapshot,
                    )?),
                ])
                .build(),
        )
        .await?;
    let parsed = serde_json::from_str::<DreamMemoryModelOutput>(response.content.trim()).map_err(
        |error| {
            compaction_summary_error(format!("parse compaction json for session '{session_id}'"))
                .with_source(error)
        },
    )?;
    let DreamMemoryModelOutput::Compaction {
        title,
        facts,
        preferences,
        open_tasks,
        risks,
        memory_candidates,
    } = parsed
    else {
        return Err(compaction_summary_error(format!(
            "Dream Memory mode mismatch for session '{session_id}'"
        )));
    };
    let parsed = CompactionMemoryOutput {
        title,
        facts,
        preferences,
        open_tasks,
        risks,
        memory_candidates,
    };
    if parsed.title.trim().is_empty() {
        return Err(compaction_summary_error(format!(
            "compaction title is blank for session '{session_id}'"
        )));
    }
    validate_memory_candidates(&parsed.memory_candidates).map_err(|error| {
        compaction_summary_error(format!("validate compaction for session '{session_id}'"))
            .with_source(error)
    })?;
    Ok((parsed, response.usage))
}

fn compaction_summary_error(context: impl std::fmt::Display) -> TalosError {
    TalosError::new(
        talos_error::ErrorCode::ContextCompactionFailed,
        "The generated memory summary was invalid.",
    )
    .context(context)
}

async fn latest_summary_compact_cursor(
    session_artifact_store: &dyn crate::KernelSessionArtifactStore,
    workspace_root: &std::path::Path,
    session_id: &str,
) -> TalosResult<Option<talos_prompt::CompactPromptCursor>> {
    Ok(session_artifact_store
        .load_summaries(workspace_root, session_id, 1)
        .await?
        .into_iter()
        .last()
        .map(|summary| talos_prompt::CompactPromptCursor {
            covers_until_seq: summary.covers_until_seq,
        }))
}

pub async fn compact_session_memory(
    params: MemoryFormationParams<'_>,
    selected_model: &str,
    llm_provider: Arc<dyn LlmProvider>,
    policy: MemoryCompactionPolicy,
) -> TalosResult<MemoryFormationReport> {
    let MemoryFormationParams {
        session_id,
        dream_memory_store,
        memory_scope,
        session_artifact_store,
        session_prompt_context_source,
        memory_progress_store,
        kernel_config,
        ..
    } = params;
    let mut usage_report = MemoryFormationReport::default();
    let compact_cursor = latest_summary_compact_cursor(
        session_artifact_store,
        std::path::Path::new(&kernel_config.workspace_dir),
        session_id,
    )
    .await?;
    let previous_covers_until_seq = compact_cursor
        .map(|cursor| cursor.covers_until_seq)
        .unwrap_or_default();
    let memory_processed_until_event_seq = memory_progress_store
        .processed_until_event_seq(session_id)
        .await?;
    let history = super::memory_context::load_memory_context(
        session_prompt_context_source,
        params.history_window(
            compact_cursor,
            kernel_config.compaction.source_recent_tool_results_limit,
            false,
        ),
        super::memory_context::MemoryContextBudget {
            tokens: policy.compact_input_budget_tokens.unwrap_or_default(),
            message_max_chars: None,
            tool_results_keep: kernel_config.compaction.tool_output_keep_last,
            tool_exchanges_keep: kernel_config.compaction.tool_exchange_keep_last,
        },
    )
    .await?;
    if history.trimmed_count > 0 {
        tracing::debug!(
            session_id = %session_id,
            transcript_budget_tokens = policy.compact_input_budget_tokens,
            trimmed_unit_count = history.trimmed_count,
            trimmed_unit_kind = ?history.trimmed_kind,
            "trimmed transcript units before memory compaction"
        );
    }
    usage_report.trimmed_context_unit_count = history.trimmed_count as u32;
    usage_report.trimmed_context_unit_kind = history.trimmed_kind;
    let Some(coverage) = history.coverage else {
        tracing::debug!(
            session_id = %session_id,
            previous_covers_until_seq,
            "skip session summary persistence because compact input has no contiguous uncovered history"
        );
        return Ok(usage_report);
    };
    let occurred_at = coverage.occurred_at;
    let date = date_for_timestamp(occurred_at, &kernel_config.timezone)?;
    let snapshot = dream_memory_store.read_day(memory_scope, date).await?;
    let selected_model = kernel_config
        .compaction
        .model
        .clone()
        .unwrap_or_else(|| selected_model.to_string());
    let (summary, summary_usage) = request_compaction_output(
        session_id,
        &selected_model,
        llm_provider,
        &history.transcript,
        &snapshot,
    )
    .await?;
    usage_report.record_usage(&summary_usage);
    let session_summary_content = render_session_summary_content(&summary);
    // Check delivery attribution across the full loaded window before
    // transcript/coverage trimming; later delivery turns trimmed from
    // HistoryTurn or truncated in projection can still retain tool content.
    let contains_delivery = history
        .source_turns
        .iter()
        .any(|turn| turn.delivery_attributed);
    let covered_turns: Vec<_> = history
        .source_turns
        .iter()
        .filter(|turn| {
            u64::try_from(turn.completed_event_seq).is_ok_and(|seq| {
                seq >= coverage.covers_from_seq && seq <= coverage.covers_until_seq
            })
        })
        .collect();
    if memory_processed_until_event_seq == previous_covers_until_seq {
        if !contains_delivery {
            params
                .commit_memory(
                    &snapshot,
                    memory_processed_until_event_seq,
                    coverage,
                    summary.memory_candidates,
                )
                .await?;
        } else if !covered_turns.is_empty()
            && covered_turns.iter().all(|turn| turn.delivery_attributed)
        {
            params
                .memory_progress_store
                .advance_processed_until_event_seq(
                    session_id,
                    memory_processed_until_event_seq,
                    coverage.covers_until_seq,
                )
                .await?;
        }
    }

    tracing::debug!(
        session_id = %session_id,
        previous_covers_until_seq,
        covers_from_seq = coverage.covers_from_seq,
        covers_until_seq = coverage.covers_until_seq,
        source_turn_count = coverage.source_turn_count,
        compacted_unit_count = history.unit_count,
        "compact summary coverage advanced"
    );
    usage_report.covers_from_seq = Some(coverage.covers_from_seq);
    usage_report.covers_until_seq = Some(coverage.covers_until_seq);
    session_artifact_store
        .save_summary(
            std::path::Path::new(&kernel_config.workspace_dir),
            &crate::KernelSessionSummary {
                version: 2,
                header: crate::KernelArtifactHeader {
                    id: Uuid::new_v4().to_string(),
                    session_id: session_id.to_string(),
                    turn_id: None,
                    timestamp: Utc::now(),
                },
                covers_until_seq: coverage.covers_until_seq,
                source_turn_count: coverage.source_turn_count,
                content: session_summary_content,
            },
        )
        .await?;

    Ok(usage_report)
}

fn sum_optional_tokens(left: Option<u32>, right: Option<u32>) -> Option<u32> {
    match (left, right) {
        (Some(left), Some(right)) => Some(left.saturating_add(right)),
        (Some(left), None) => Some(left),
        (None, Some(right)) => Some(right),
        (None, None) => None,
    }
}
