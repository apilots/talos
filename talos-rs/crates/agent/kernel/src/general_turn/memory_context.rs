use super::memory_summary::{
    compact_summary_coverage, estimate_transcript_tokens, render_transcript,
    skipped_omitted_until_seq, trim_transcript_units_to_budget, CompactSummaryCoverage,
};
use crate::{SessionPromptContextConfig, SessionPromptContextSource};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_prompt::CompactionTrimUnitKind;

pub(super) struct MemoryContextBudget {
    pub tokens: usize,
    pub message_max_chars: Option<usize>,
    pub tool_results_keep: usize,
    pub tool_exchanges_keep: usize,
}

/// Both consumers use the exact units selected under the history budget.
pub(super) struct MemoryTranscript {
    pub transcript: String,
    pub coverage: Option<CompactSummaryCoverage>,
    pub skipped_until_seq: Option<u64>,
    pub source_turns: Vec<crate::SessionPromptSourceTurn>,
    pub unit_count: usize,
    pub trimmed_count: usize,
    pub trimmed_kind: Option<CompactionTrimUnitKind>,
}

/// Reload a smaller canonical prefix when Turn grouping would discard all
/// readable history. The source, not a sliced projection, owns new coverage.
pub(super) async fn load_memory_context(
    source: &dyn SessionPromptContextSource,
    mut config: SessionPromptContextConfig,
    budget: MemoryContextBudget,
) -> TalosResult<MemoryTranscript> {
    loop {
        let mut context = source.load(config.clone()).await?;
        if let Some(max_chars) = budget.message_max_chars {
            for message in &mut context.prompt.recent_messages {
                if message.text.chars().count() > max_chars {
                    message.text = message.text.chars().take(max_chars).collect();
                }
            }
        }
        let (units, trimmed_count, trimmed_kind) = trim_transcript_units_to_budget(
            &context,
            budget.tokens,
            budget.tool_results_keep,
            budget.tool_exchanges_keep,
        );
        if budget.tokens == 0
            || units.iter().any(|unit| unit.is_history_turn())
            || context
                .prompt
                .recent_messages
                .iter()
                .all(|message| message.text.trim().is_empty())
        {
            let unit_count = units.len();
            let transcript = render_transcript(&units);
            let previous_seq = config
                .compact_cursor
                .map_or(0, |cursor| cursor.covers_until_seq);
            let coverage = if transcript.is_empty() {
                None
            } else {
                compact_summary_coverage(previous_seq, &units, &context.source_turns)?
            };
            let skipped_until_seq = if coverage.is_none() {
                skipped_omitted_until_seq(previous_seq, &context.source_turns)?
            } else {
                None
            };
            drop(units);
            return Ok(MemoryTranscript {
                transcript,
                coverage,
                skipped_until_seq,
                source_turns: context.source_turns,
                unit_count,
                trimmed_count,
                trimmed_kind,
            });
        }
        let mut prefix = context;
        let mut fitting_messages = 0;
        for message in std::mem::take(&mut prefix.prompt.recent_messages) {
            prefix.prompt.recent_messages.push(message);
            let (units, _, _) = trim_transcript_units_to_budget(
                &prefix,
                budget.tokens,
                budget.tool_results_keep,
                budget.tool_exchanges_keep,
            );
            if !units.iter().any(|unit| unit.is_history_turn())
                || estimate_transcript_tokens(&render_transcript(&units)) > budget.tokens
            {
                break;
            }
            fitting_messages += 1;
        }
        let next_limit = fitting_messages.max(1);
        if config
            .source_message_limit
            .is_some_and(|limit| next_limit >= limit)
        {
            return Err(TalosError::new(
                ErrorCode::ContextWindowExceeded,
                "One history message exceeds the memory transcript budget.",
            ));
        }
        config.source_message_limit = Some(next_limit);
    }
}
