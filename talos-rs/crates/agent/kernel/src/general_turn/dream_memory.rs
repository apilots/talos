use super::dream_memory_prompt::{
    date_for_timestamp, formation_user_prompt, DreamMemoryFormationMode,
    DREAM_MEMORY_FORMATION_PROMPT,
};
use super::memory_summary::validate_memory_candidates;
use super::*;
use talos_llm_provider::ChatResponse;

const DREAM_MEMORY_TRANSCRIPT_MAX_CHARS: usize = 4_000;

/// Forms one bounded, contiguous Dream Memory batch for a session tail.
pub async fn form_dream_session_memory<F, Fut>(
    params: MemoryFormationParams<'_>,
    model_call: F,
) -> TalosResult<MemoryFormationReport>
where
    F: FnOnce(Vec<ChatMessage>) -> Fut,
    Fut: std::future::Future<Output = TalosResult<ChatResponse>>,
{
    let MemoryFormationParams {
        session_id,
        dream_memory_store,
        memory_scope,
        session_prompt_context_source,
        memory_progress_store,
        kernel_config,
        ..
    } = params;
    let mut memory_processed_until_event_seq = memory_progress_store
        .processed_until_event_seq(session_id)
        .await?;
    let transcript_max_chars = kernel_config
        .compaction
        .recent_messages_max_chars
        .clamp(1, DREAM_MEMORY_TRANSCRIPT_MAX_CHARS);
    let message_max_chars = transcript_max_chars.saturating_sub(64).div_ceil(2).max(1);
    let (history, coverage) = loop {
        let cursor =
            (memory_processed_until_event_seq > 0).then_some(talos_prompt::CompactPromptCursor {
                covers_until_seq: memory_processed_until_event_seq,
            });
        let history = super::memory_context::load_memory_context(
            session_prompt_context_source,
            params.history_window(cursor, 0, true),
            super::memory_context::MemoryContextBudget {
                tokens: transcript_max_chars.div_ceil(4),
                message_max_chars: Some(message_max_chars),
                tool_results_keep: 0,
                tool_exchanges_keep: 0,
            },
        )
        .await?;
        if let Some(coverage) = history.coverage {
            break (history, coverage);
        }
        if let Some(skipped_until) = history
            .skipped_until_seq
            .filter(|sequence| *sequence > memory_processed_until_event_seq)
        {
            memory_progress_store
                .advance_processed_until_event_seq(
                    session_id,
                    memory_processed_until_event_seq,
                    skipped_until,
                )
                .await?;
            memory_processed_until_event_seq = skipped_until;
            continue;
        }
        return Ok(MemoryFormationReport::default());
    };
    let occurred_at = coverage.occurred_at;
    let date = date_for_timestamp(occurred_at, &kernel_config.timezone)?;
    let snapshot = dream_memory_store.read_day(memory_scope, date).await?;
    let response = model_call(vec![
        ChatMessage::system(DREAM_MEMORY_FORMATION_PROMPT),
        ChatMessage::user(formation_user_prompt(
            DreamMemoryFormationMode::Maintenance,
            &history.transcript,
            &snapshot,
        )?),
    ])
    .await?;
    let output = serde_json::from_str::<DreamMemoryModelOutput>(response.content.trim()).map_err(
        |error| {
            TalosError::internal_with_source(
                "The generated Dream Memory summary was invalid.",
                error,
            )
            .context(format!(
                "parse Dream Memory json for session '{session_id}'"
            ))
        },
    )?;
    let DreamMemoryModelOutput::Maintenance { memory_candidates } = output else {
        return Err(
            TalosError::internal("The generated Dream Memory summary was invalid.").context(
                format!("Dream Memory mode mismatch for session '{session_id}'"),
            ),
        );
    };
    validate_memory_candidates(&memory_candidates)?;
    params
        .commit_memory(
            &snapshot,
            memory_processed_until_event_seq,
            coverage,
            memory_candidates,
        )
        .await?;

    let mut report = MemoryFormationReport {
        covers_from_seq: Some(coverage.covers_from_seq),
        covers_until_seq: Some(coverage.covers_until_seq),
        ..MemoryFormationReport::default()
    };
    report.record_usage(&response.usage);
    Ok(report)
}
