//! Native `/compact` translation for ACP Sessions.

use agent_client_protocol::{schema::MaybeUndefined, v2::schema};
use talos_agent::{
    AgentEventSink, AgentOperationControl, AgentResult, SessionCompactionParams,
    SessionCompactionResult,
};
use talos_agent_api::{
    AgentContextCompaction, AgentContextCompactionDelta, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics,
};
use talos_error::{ErrorCode, TalosError};
use talos_run_control::Cancellation;
use talos_types::{
    ContextCompactionOutcome, ContextCompactionStage, ContextCompactionTrigger, TokenUsage,
};

use super::{busy, AcpSession, CancelOnDrop, LiveSession};
use crate::binding::Binding;
use crate::connection::prompt::Event;
use crate::output::{content_text, token_usage, unix_timestamp_secs, Compactions};
use crate::prompt;

#[derive(Default)]
struct CompactRun {
    compactions: Compactions,
    fallback_summary: String,
    idle_usage: Option<schema::Usage>,
    stop_reason: Option<schema::StopReason>,
}

pub(super) fn unsupported_compaction() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "This ACP Agent does not support explicit context compaction",
    )
}

pub(super) async fn emit_no_changes(
    events: &AgentEventSink,
) -> AgentResult<SessionCompactionResult> {
    let message = events.start_message(AgentMessageRole::Agent).await?;
    let block = events
        .start_block(
            &message,
            AgentMessageBlockContent::ContextCompaction(AgentContextCompaction {
                trigger: ContextCompactionTrigger::UserRequested,
                stage: ContextCompactionStage::Preparing,
                outcome: None,
                metrics: None,
                message: None,
            }),
        )
        .await?;
    events
        .append_block_delta(
            &block,
            AgentMessageBlockDeltaContent::ContextCompaction(AgentContextCompactionDelta {
                stage: Some(ContextCompactionStage::Completed),
                outcome: Some(ContextCompactionOutcome::NoChanges),
                metrics: None,
                message: Some("No native session to compact.".into()),
            }),
        )
        .await?;
    events
        .complete_block(&block, AgentMessageBlockStatus::Completed)
        .await?;
    events
        .complete_message(&message, AgentMessageStatus::Completed)
        .await?;
    Ok(SessionCompactionResult {
        usage: TokenUsage::default(),
    })
}

pub(super) async fn compact_live(
    live: &mut LiveSession,
    primary: bool,
    events: &AgentEventSink,
    cancellation: &Cancellation,
    session_cancellation: &Cancellation,
) -> AgentResult<SessionCompactionResult> {
    live.drain_idle_incoming()?;
    if !live.has_available_command("compact") {
        return Err(unsupported_compaction());
    }
    if cancellation.is_requested() || session_cancellation.is_requested() {
        return Err(crate::cancelled());
    }

    let mut run = CompactRun::default();
    run.compactions
        .start_initial(events, ContextCompactionTrigger::UserRequested)
        .await?;
    if let Err(error) = live.prompt.submit(
        &live.native.session,
        vec![schema::ContentBlock::from("/compact")],
        crate::connection::prompt::UserEcho::Optional,
    ) {
        let _ = run
            .compactions
            .finish(
                events,
                AgentMessageStatus::Failed,
                AgentMessageBlockStatus::Failed,
            )
            .await;
        return Err(error);
    }

    let mut cancel_guard = CancelOnDrop {
        session: live.native.session.clone(),
        armed: true,
    };
    let (cancel_sent, loop_result) = run_compact_loop(
        live,
        primary,
        events,
        cancellation,
        session_cancellation,
        &mut run,
    )
    .await;
    cancel_guard.armed = !live.prompt.is_idle();

    if let Err(error) = loop_result {
        let (message_status, block_status) = if error.is_code(ErrorCode::Cancelled) {
            (
                AgentMessageStatus::Cancelled,
                AgentMessageBlockStatus::Cancelled,
            )
        } else {
            (AgentMessageStatus::Failed, AgentMessageBlockStatus::Failed)
        };
        let _ = run
            .compactions
            .finish(events, message_status, block_status)
            .await;
        return Err(error);
    }

    if cancel_sent
        || matches!(run.stop_reason, Some(schema::StopReason::Cancelled))
        || run.compactions.any_cancelled()
    {
        run.compactions
            .finish(
                events,
                AgentMessageStatus::Cancelled,
                AgentMessageBlockStatus::Cancelled,
            )
            .await?;
        cancel_guard.armed = false;
        return Err(crate::cancelled());
    }

    if let Some(stop_error) = stop_reason_failure(run.stop_reason.as_ref()) {
        run.compactions
            .finish(
                events,
                AgentMessageStatus::Failed,
                AgentMessageBlockStatus::Failed,
            )
            .await?;
        cancel_guard.armed = false;
        return Err(TalosError::new(
            ErrorCode::ContextCompactionFailed,
            stop_error,
        ));
    }

    if let Some(error) = run.compactions.failure_message().map(str::to_owned) {
        run.compactions
            .finish(
                events,
                AgentMessageStatus::Failed,
                AgentMessageBlockStatus::Failed,
            )
            .await?;
        cancel_guard.armed = false;
        return Err(TalosError::new(ErrorCode::ContextCompactionFailed, error));
    }

    if !run.compactions.has_native_id() {
        let summary = (!run.fallback_summary.trim().is_empty()).then_some(run.fallback_summary);
        run.compactions
            .finish_fallback(events, summary, ContextCompactionOutcome::Applied)
            .await?;
    }
    run.compactions
        .finish(
            events,
            AgentMessageStatus::Completed,
            AgentMessageBlockStatus::Completed,
        )
        .await?;

    let usage = run
        .idle_usage
        .as_ref()
        .map(token_usage)
        .transpose()?
        .unwrap_or_default();
    let context = live.context_window.context_usage(unix_timestamp_secs());
    if context.is_some() || usage != TokenUsage::default() {
        events
            .update_metrics(AgentRunMetrics {
                usage: usage.clone(),
                context,
                ..Default::default()
            })
            .await?;
    }
    cancel_guard.armed = false;
    Ok(SessionCompactionResult { usage })
}

fn stop_reason_failure(stop_reason: Option<&schema::StopReason>) -> Option<String> {
    match stop_reason {
        None | Some(schema::StopReason::EndTurn) => None,
        Some(schema::StopReason::Error(reason)) => Some(reason.error.as_ref().map_or_else(
            || "ACP Agent reported context compaction failure".to_owned(),
            ToString::to_string,
        )),
        Some(other) => Some(format!(
            "ACP context compaction stopped without completing: {other:?}"
        )),
    }
}

async fn run_compact_loop(
    live: &mut LiveSession,
    primary: bool,
    events: &AgentEventSink,
    cancellation: &Cancellation,
    session_cancellation: &Cancellation,
    run: &mut CompactRun,
) -> (bool, AgentResult<()>) {
    let mut cancel_sent = false;
    loop {
        let event = live
            .next_prompt(cancellation, session_cancellation, &mut cancel_sent)
            .await;
        match event {
            Err(error) => return (cancel_sent, Err(error)),
            Ok(Event::Acknowledged | Event::CancellationSent) => (),
            Ok(Event::Completed(idle)) => {
                run.idle_usage = idle.usage.map(|u| *u);
                run.stop_reason = idle.stop_reason;
                return (cancel_sent, Ok(()));
            }
            Ok(Event::Interaction(interaction)) => {
                let _ = interaction.cancel();
                let _ = live.cancel_foreground_until(cancellation).await;
                return (
                    cancel_sent,
                    Err(TalosError::new(
                        ErrorCode::InvalidRequest,
                        "ACP context compaction cannot wait for user input",
                    )),
                );
            }
            Ok(Event::Update(update)) => {
                if primary {
                    if let Err(error) = super::turn::validate_primary_update(&update) {
                        return (cancel_sent, Err(error));
                    }
                }
                live.observe_update(&update);
                if let Err(error) = project_update(events, run, *update).await {
                    return (cancel_sent, Err(error));
                }
            }
        }
    }
}

async fn project_update(
    events: &AgentEventSink,
    run: &mut CompactRun,
    update: schema::SessionUpdate,
) -> AgentResult<()> {
    match update {
        schema::SessionUpdate::CompactionUpdate(compaction) => {
            run.compactions
                .apply_update(events, ContextCompactionTrigger::UserRequested, compaction)
                .await?;
        }
        schema::SessionUpdate::CompactionSummaryChunk(chunk) => {
            run.compactions
                .apply_chunk(events, ContextCompactionTrigger::UserRequested, chunk)
                .await?;
        }
        schema::SessionUpdate::AgentMessageChunk(chunk) => {
            if let Some(text) = content_text(&chunk.content) {
                run.fallback_summary.push_str(&text);
            }
        }
        schema::SessionUpdate::AgentMessage(message) => match message.content {
            MaybeUndefined::Value(blocks) => {
                run.fallback_summary = blocks.iter().filter_map(content_text).collect();
            }
            MaybeUndefined::Null => run.fallback_summary.clear(),
            MaybeUndefined::Undefined => {}
        },
        _ => {}
    }
    Ok(())
}

impl AcpSession {
    pub(super) async fn compact_session(
        &self,
        params: SessionCompactionParams,
    ) -> AgentResult<SessionCompactionResult> {
        let cancellation = params.control.cancellation();
        let session_cancellation = self.control.cancellation();
        if cancellation.is_requested() || session_cancellation.is_requested() {
            return Err(crate::cancelled());
        }

        let mut state = self.live.try_lock().map_err(|_| busy())?;
        LiveSession::discard_disconnected(&mut state);
        let binding = Binding::load(self.provider.bindings.as_ref(), &self.binding_key).await?;
        if let Some(live) = state.as_mut() {
            if let Some(current) = binding
                .as_ref()
                .filter(|b| b.session_id == live.binding.session_id)
            {
                live.binding = current.clone();
            } else {
                let _ = live.native.session.close().await;
                state.take();
            }
        }
        let Some(binding) = binding else {
            return emit_no_changes(&params.events).await;
        };

        let cwd = params
            .context
            .working_directory
            .as_deref()
            .unwrap_or(&self.context.workspace.root);
        binding.require_cwd(cwd)?;
        self.check_binding_policy(&binding)?;

        if let Some(live) = state.as_mut() {
            if live.foreground.is_some() || live.pending.is_some() {
                return Err(TalosError::new(
                    ErrorCode::ActiveTurnRunning,
                    "ACP Session is waiting for its pending Turn input",
                ));
            }
            live.require_idle_prompt()?;
        } else {
            let attached = self.resume_for_compact(&params.control, &binding).await?;
            *state = Some(attached);
        }
        let live = state.as_mut().expect("native Session");
        if self.is_primary() {
            crate::permissions::apply_primary(
                &live.native,
                &params.context,
                &self.provider,
                live.binding.primary_mode(),
            )
            .await?;
        }
        compact_live(
            live,
            self.is_primary(),
            &params.events,
            &cancellation,
            &session_cancellation,
        )
        .await
    }

    async fn resume_for_compact(
        &self,
        control: &AgentOperationControl,
        binding: &Binding,
    ) -> AgentResult<LiveSession> {
        let cancellation = control.cancellation();
        let session_cancellation = self.control.cancellation();
        let connection = tokio::select! {
            biased;
            _ = cancellation.requested() => return Err(crate::cancelled()),
            _ = session_cancellation.requested() => return Err(crate::cancelled()),
            connection = self.handle() => connection?,
        };
        let instructions =
            prompt::session_instructions(&self.context, connection.supports_system_prompt())
                .await?;
        let delivered_instructions = instructions
            .as_deref()
            .map(prompt::instructions_fingerprint);
        let native = connection
            .resume(
                &binding.session_id,
                &binding.cwd,
                self.work.clone(),
                instructions,
            )
            .await?;
        self.validate_resumed_mode(binding, &native).await?;
        Ok(LiveSession::new(
            connection,
            binding.clone(),
            native,
            delivered_instructions,
        ))
    }
}

#[cfg(test)]
#[path = "compact_tests.rs"]
mod tests;
