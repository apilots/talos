use std::sync::Arc;

use talos_agent::{
    AgentFuture, AgentResult, SessionHistoryReadParams, SessionHistoryReadTurn,
    SessionHistoryReader, SessionHistoryWindow,
};
use talos_agent_api::{
    AgentEventPayload, AgentRunFailure, AgentRunOutput, AgentRunResult, SessionHistoryTurn,
};
use talos_agent_provider_kernel::KernelMemoryProgressStore;
use talos_agent_store::WorkerExecutionStore;
use talos_error::TalosError;

// Local context loading is independent of the RPC page budget. The Kernel
// applies its configured per-message/tool prompt limits after this bounded read.
pub(crate) const MAX_LOCAL_HISTORY_BYTES: usize = 16 * 1024 * 1024;

/// The same local reader is injected into every Provider on this Worker.
#[derive(Clone)]
pub(crate) struct WorkerExecutionHistory(pub Arc<WorkerExecutionStore>);

impl SessionHistoryReader for WorkerExecutionHistory {
    fn append_supplement(
        &self,
        supplement: talos_agent_api::trajectory::SessionHistorySupplement,
    ) -> AgentFuture<'_, AgentResult<()>> {
        Box::pin(async move { self.0.append_supplement(supplement).await })
    }

    fn read(
        &self,
        params: SessionHistoryReadParams,
    ) -> AgentFuture<'_, AgentResult<Vec<SessionHistoryReadTurn>>> {
        Box::pin(async move {
            if params.limit == 0 || params.message_limit == 0 {
                return Ok(Vec::new());
            }
            let after = match &params.window {
                SessionHistoryWindow::Latest => None,
                SessionHistoryWindow::OldestAfter {
                    completed_event_seq,
                } => Some(*completed_event_seq),
            };
            let latest = matches!(params.window, SessionHistoryWindow::Latest);
            let mut terminals = self
                .0
                .terminal_events(&params.session_id, after, params.limit.min(256))
                .await?;
            if latest {
                terminals.reverse();
            }
            let mut result = Vec::new();
            let mut bytes = 0;
            for (offset, event) in terminals {
                let delivery_input = self.0.turn_delivery_input(&event.identity).await?;
                if params.exclude_delivery_inputs && delivery_input.is_some() {
                    let turn_result = match event.payload {
                        AgentEventPayload::TurnCompleted(completion) => {
                            AgentRunResult::Completed(AgentRunOutput {
                                messages: Vec::new(),
                                metrics: Default::default(),
                                completion,
                            })
                        }
                        AgentEventPayload::TurnFailed(failure) => {
                            AgentRunResult::Failed(AgentRunFailure {
                                messages: Vec::new(),
                                metrics: Default::default(),
                                failure,
                            })
                        }
                        _ => {
                            return Err(TalosError::internal("Worker terminal history is invalid."))
                        }
                    };
                    result.push(SessionHistoryReadTurn {
                        turn: SessionHistoryTurn {
                            automation_input: None,
                            delivery_input: None,
                            identity: event.identity,
                            result: turn_result,
                            preceding_notices: Vec::new(),
                            notices: Vec::new(),
                            completed_event_seq: offset,
                            completed_at: event.occurred_at,
                        },
                        covered_until_event_seq: offset,
                        read_after_event_seq: after.unwrap_or_default(),
                        message_event_sequences: Vec::new(),
                        delivery_input,
                    });
                    continue;
                }
                let metrics = self.0.history_metrics(&event.identity).await?;
                let automation_input = self.0.turn_automation_origin(&event.identity).await?;
                let metadata_budget =
                    serde_json::to_vec(&(&event, &metrics, &automation_input, &delivery_input))
                        .map_err(|error| {
                            TalosError::internal_with_source(
                                "Measure Worker history metadata.",
                                error,
                            )
                        })?
                        .len()
                        + 1024;
                if bytes + metadata_budget + 2 * agent_protocol::MAX_EXECUTION_EVENT_BYTES
                    >= MAX_LOCAL_HISTORY_BYTES
                {
                    break;
                }
                let page = self
                    .0
                    .history_messages(
                        &event.identity,
                        after,
                        params.message_limit,
                        MAX_LOCAL_HISTORY_BYTES - bytes - metadata_budget,
                    )
                    .await?;
                let covered_until_event_seq = if page.has_more {
                    page.covered_until_event_seq
                } else {
                    offset
                };
                let has_more_messages = page.has_more;
                let turn_result = match event.payload {
                    AgentEventPayload::TurnCompleted(completion) => {
                        AgentRunResult::Completed(AgentRunOutput {
                            messages: page.messages,
                            metrics,
                            completion,
                        })
                    }
                    AgentEventPayload::TurnFailed(failure) => {
                        AgentRunResult::Failed(AgentRunFailure {
                            messages: page.messages,
                            metrics,
                            failure,
                        })
                    }
                    _ => return Err(TalosError::internal("Worker terminal history is invalid.")),
                };
                let turn = SessionHistoryTurn {
                    automation_input,
                    delivery_input: None,
                    identity: event.identity,
                    result: turn_result,
                    preceding_notices: Vec::new(),
                    notices: Vec::new(),
                    completed_event_seq: offset,
                    completed_at: event.occurred_at,
                };
                bytes += page.bytes + metadata_budget;
                result.push(SessionHistoryReadTurn {
                    turn,
                    covered_until_event_seq,
                    read_after_event_seq: after.unwrap_or_default(),
                    message_event_sequences: page.message_event_sequences,
                    delivery_input,
                });
                // An oldest read must finish this Turn before visiting a later one.
                if !latest && has_more_messages {
                    break;
                }
            }
            if latest {
                result.reverse();
            }
            Ok(result)
        })
    }
}

#[async_trait::async_trait]
impl KernelMemoryProgressStore for WorkerExecutionHistory {
    async fn processed_until_event_seq(&self, session_id: &str) -> AgentResult<u64> {
        self.0.memory_progress(session_id).await
    }
    async fn advance_processed_until_event_seq(
        &self,
        session_id: &str,
        expected_until_seq: u64,
        next_until_seq: u64,
    ) -> AgentResult<()> {
        self.0
            .advance_memory_progress(session_id, expected_until_seq, next_until_seq)
            .await
    }
}

#[cfg(test)]
#[path = "execution_history_tests.rs"]
pub(crate) mod tests;
