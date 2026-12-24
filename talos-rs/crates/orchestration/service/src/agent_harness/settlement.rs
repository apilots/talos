use agent_protocol::{AgentExecutionSettlement, AgentRunFailure};
use std::sync::Arc;
use talos_agent_api::{
    AgentContinuationRef, AgentEvent, AgentEventPayload, AgentInterruptOutcome,
    AgentMessageBlockStatus, AgentMessageStatus, AgentPendingInput, AgentStopReason,
    AgentTurnCompleted, AgentTurnFailed,
};
use talos_run_control::{CleanupReport, Settlement, SettlementKind, SpawnError};

use talos_agent::{
    AgentContext, AgentEventPipeline, AgentResult, AgentRunSettlement, AgentSessionContext,
    LocalTerminalObserver,
};

pub(super) type TerminalObserver<'a> = (&'a AgentContext, &'a Arc<LocalTerminalObserver>);

pub(super) async fn settle_waiting(
    pipeline: &AgentEventPipeline,
    pending: AgentPendingInput,
    continuation: &AgentContinuationRef,
    execution_store: &talos_store::SqliteExecutionStore,
    session: &AgentSessionContext,
) -> AgentResult<AgentRunSettlement> {
    let event = pipeline
        .record(AgentEventPayload::WaitingForInput(pending))
        .await?;
    execution_store
        .record_waiting_continuation(session, &event.identity, event.sequence, continuation)
        .await?;
    let metrics = pipeline.metrics().await;
    pipeline
        .persist_settlement(
            &event,
            AgentExecutionSettlement::WaitingForInput {
                metrics: metrics.clone(),
            },
        )
        .await?;
    Ok(AgentRunSettlement::WaitingForInput { event, metrics })
}

pub(super) async fn settle_completed(
    pipeline: &AgentEventPipeline,
    stop_reason: AgentStopReason,
    observer: Option<TerminalObserver<'_>>,
) -> AgentResult<AgentRunSettlement> {
    let event = pipeline
        .record(AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason,
        }))
        .await?;
    finished_settlement(pipeline, event, Ok(()), observer).await
}

pub(super) async fn settle_failure(
    pipeline: &AgentEventPipeline,
    error: impl Into<AgentRunFailure>,
    observer: Option<TerminalObserver<'_>>,
) -> AgentResult<AgentRunSettlement> {
    let error = error.into();
    let cancelled = error.error().is_code(talos_error::ErrorCode::Cancelled);
    pipeline
        .close_open_lifecycle(
            if cancelled {
                AgentMessageStatus::Cancelled
            } else {
                AgentMessageStatus::Failed
            },
            if cancelled {
                AgentMessageBlockStatus::Cancelled
            } else {
                AgentMessageBlockStatus::Failed
            },
        )
        .await
        .inspect_err(|_| talos_logging::report_error(error.error()))?;
    let product_error = error.clone().into_error();
    let event = pipeline
        .record(AgentEventPayload::TurnFailed(AgentTurnFailed {
            error: product_error.to_api_error(),
            retryable: error.is_retryable(),
        }))
        .await
        .inspect_err(|_| talos_logging::report_error(error.error()))?;
    finished_settlement(pipeline, event, Err(product_error), observer).await
}

async fn finished_settlement(
    pipeline: &AgentEventPipeline,
    event: AgentEvent,
    result: talos_error::TalosResult<()>,
    observer: Option<TerminalObserver<'_>>,
) -> AgentResult<AgentRunSettlement> {
    let memory_usage = match observer {
        Some((context, observer)) => observer(context.clone(), event.clone()).await,
        None => Vec::new(),
    };
    let metrics = pipeline.metrics().await;
    pipeline
        .persist_settlement(
            &event,
            AgentExecutionSettlement::Finished {
                missing_registration: None,
                metrics: metrics.clone(),
                memory_usage,
            },
        )
        .await?;
    Ok(AgentRunSettlement::Finished {
        event,
        metrics,
        result,
    })
}

pub(super) fn cleanup_confirmed(settlement: &Settlement) -> bool {
    matches!(settlement.cleanup, CleanupReport::Confirmed)
}

pub(super) fn cleanup_task_count(settlement: &Settlement) -> u32 {
    match &settlement.cleanup {
        CleanupReport::Confirmed => 0,
        CleanupReport::Unconfirmed { count, .. } => u32::try_from(*count).unwrap_or(u32::MAX),
    }
}

pub(super) fn cleanup_error(settlement: &Settlement) -> talos_error::TalosError {
    let count = match &settlement.cleanup {
        CleanupReport::Confirmed => 0,
        CleanupReport::Unconfirmed { count, .. } => *count,
    };
    talos_error::TalosError::new(
        talos_error::ErrorCode::RunCleanupUnconfirmed,
        format!("Agent Provider cleanup is unconfirmed for {count} task(s)"),
    )
}

pub(super) fn interrupt_outcome(settlement: &Settlement) -> AgentInterruptOutcome {
    match (&settlement.kind, &settlement.cleanup) {
        (_, CleanupReport::Unconfirmed { .. }) => AgentInterruptOutcome::CleanupUnconfirmed {
            task_count: cleanup_task_count(settlement),
        },
        (SettlementKind::Completed, CleanupReport::Confirmed) => AgentInterruptOutcome::Completed,
        (SettlementKind::Cancelled(_), CleanupReport::Confirmed) => {
            AgentInterruptOutcome::Cancelled
        }
    }
}

pub(super) fn spawn_error(error: SpawnError) -> talos_error::TalosError {
    let message = match error {
        SpawnError::Closed => "Agent run control stopped accepting Provider tasks",
        SpawnError::CapacityExceeded => "Agent run control reached its Provider task capacity",
    };
    talos_error::TalosError::new(talos_error::ErrorCode::InternalError, message)
}
