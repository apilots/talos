//! Context-window occupancy tracking and ACP compaction event mapping.

use agent_client_protocol::{schema::MaybeUndefined, v2::schema};
use talos_agent::{AgentEventSink, AgentMessageBlockHandle, AgentMessageHandle, AgentResult};
use talos_agent_api::{
    AgentContextCompaction, AgentContextCompactionDelta, AgentMessageBlockContent,
    AgentMessageBlockDeltaContent, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
};
use talos_types::{
    ContextCompactionOutcome, ContextCompactionStage, ContextCompactionTrigger, ContextUsage,
};

/// Tracks ACP `UsageUpdate` patch/clear semantics across updates.
#[derive(Clone, Default)]
pub(crate) struct ContextWindowState {
    used: Option<u64>,
    size: Option<u64>,
}

impl ContextWindowState {
    pub(crate) fn is_empty(&self) -> bool {
        self.used.is_none() && self.size.is_none()
    }

    pub(crate) fn apply(&mut self, update: &schema::UsageUpdate) {
        match update.used {
            MaybeUndefined::Value(used) => self.used = Some(used),
            MaybeUndefined::Null => self.used = None,
            MaybeUndefined::Undefined => {}
        }
        match update.size {
            MaybeUndefined::Value(size) => self.size = Some(size),
            MaybeUndefined::Null => self.size = None,
            MaybeUndefined::Undefined => {}
        }
    }

    pub(crate) fn context_usage(&self, measured_at: i64) -> Option<ContextUsage> {
        let (Some(used), Some(size)) = (self.used, self.size) else {
            return None;
        };
        let used = u32::try_from(used).unwrap_or(u32::MAX);
        let size = u32::try_from(size).unwrap_or(u32::MAX);
        ContextUsage::new(used, size, size, measured_at)
    }
}

pub(crate) fn unix_timestamp_secs() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |duration| {
            i64::try_from(duration.as_secs()).unwrap_or(i64::MAX)
        })
}

struct CompactionEntry {
    id: Option<String>,
    handle: AgentMessageHandle,
    block: AgentMessageBlockHandle,
    status: schema::CompactionStatus,
    summary: String,
    error: Option<String>,
}

/// Maps ACP `CompactionUpdate` and `CompactionSummaryChunk` onto canonical `ContextCompaction` blocks.
#[derive(Default)]
pub(crate) struct Compactions {
    entries: Vec<CompactionEntry>,
}

impl Compactions {
    pub(crate) fn has_native_id(&self) -> bool {
        self.entries.iter().any(|entry| entry.id.is_some())
    }

    pub(crate) fn failure_message(&self) -> Option<&str> {
        self.entries.iter().rev().find_map(|entry| {
            matches!(entry.status, schema::CompactionStatus::Failed).then(|| {
                entry
                    .error
                    .as_deref()
                    .filter(|err| !err.is_empty())
                    .unwrap_or("ACP context compaction failed")
            })
        })
    }

    pub(crate) fn any_cancelled(&self) -> bool {
        self.entries
            .iter()
            .any(|entry| matches!(entry.status, schema::CompactionStatus::Cancelled))
    }

    pub(crate) async fn start_initial(
        &mut self,
        events: &AgentEventSink,
        trigger: ContextCompactionTrigger,
    ) -> AgentResult<()> {
        let entry = start_entry(events, None, trigger).await?;
        self.entries.push(entry);
        Ok(())
    }

    async fn entry_for(
        &mut self,
        events: &AgentEventSink,
        trigger: ContextCompactionTrigger,
        id: &str,
    ) -> AgentResult<usize> {
        if let Some(index) = self
            .entries
            .iter()
            .position(|entry| entry.id.as_deref() == Some(id))
        {
            return Ok(index);
        }
        if let Some(index) = self.entries.iter().position(|entry| entry.id.is_none()) {
            self.entries[index].id = Some(id.to_owned());
            return Ok(index);
        }
        let entry = start_entry(events, Some(id.to_owned()), trigger).await?;
        self.entries.push(entry);
        Ok(self.entries.len() - 1)
    }

    pub(crate) async fn apply_update(
        &mut self,
        events: &AgentEventSink,
        trigger: ContextCompactionTrigger,
        update: schema::CompactionUpdate,
    ) -> AgentResult<()> {
        let index = self
            .entry_for(events, trigger, update.compaction_id.0.as_ref())
            .await?;
        let entry = &mut self.entries[index];

        match update.status {
            MaybeUndefined::Undefined => {}
            MaybeUndefined::Null => entry.status = schema::CompactionStatus::InProgress,
            MaybeUndefined::Value(status) => entry.status = status,
        }

        let summary_changed = match update.summary {
            MaybeUndefined::Undefined => false,
            MaybeUndefined::Null => {
                entry.summary.clear();
                true
            }
            MaybeUndefined::Value(blocks) => {
                entry.summary = blocks
                    .iter()
                    .filter_map(crate::output::content_text)
                    .collect::<String>();
                true
            }
        };

        let error_changed = match update.error {
            MaybeUndefined::Undefined => false,
            MaybeUndefined::Null => {
                entry.error = None;
                true
            }
            MaybeUndefined::Value(error) => {
                entry.error = Some(error);
                true
            }
        };

        let (stage, outcome) = map_status(&entry.status, !entry.summary.is_empty());
        let message = if matches!(entry.status, schema::CompactionStatus::Failed) {
            entry
                .error
                .clone()
                .or_else(|| summary_changed.then(|| entry.summary.clone()))
        } else if summary_changed {
            Some(entry.summary.clone())
        } else if error_changed {
            Some(entry.error.clone().unwrap_or_default())
        } else {
            None
        };

        events
            .append_block_delta(
                &entry.block,
                AgentMessageBlockDeltaContent::ContextCompaction(AgentContextCompactionDelta {
                    stage: Some(stage),
                    outcome,
                    metrics: None,
                    message,
                }),
            )
            .await
    }

    pub(crate) async fn apply_chunk(
        &mut self,
        events: &AgentEventSink,
        trigger: ContextCompactionTrigger,
        chunk: schema::CompactionSummaryChunk,
    ) -> AgentResult<()> {
        let index = self
            .entry_for(events, trigger, chunk.compaction_id.0.as_ref())
            .await?;
        let entry = &mut self.entries[index];
        if let Some(text) = crate::output::content_text(&chunk.content) {
            entry.summary.push_str(&text);
        }
        let (stage, outcome) = map_status(&entry.status, !entry.summary.is_empty());
        events
            .append_block_delta(
                &entry.block,
                AgentMessageBlockDeltaContent::ContextCompaction(AgentContextCompactionDelta {
                    stage: Some(stage),
                    outcome,
                    metrics: None,
                    message: Some(entry.summary.clone()),
                }),
            )
            .await
    }

    pub(crate) async fn finish_fallback(
        &mut self,
        events: &AgentEventSink,
        summary: Option<String>,
        outcome: ContextCompactionOutcome,
    ) -> AgentResult<()> {
        if self.entries.is_empty() {
            self.start_initial(events, ContextCompactionTrigger::UserRequested)
                .await?;
        }
        let entry = self.entries.last_mut().expect("compaction entry");
        entry.status = schema::CompactionStatus::Completed;
        if let Some(text) = &summary {
            entry.summary = text.clone();
        }
        events
            .append_block_delta(
                &entry.block,
                AgentMessageBlockDeltaContent::ContextCompaction(AgentContextCompactionDelta {
                    stage: Some(ContextCompactionStage::Completed),
                    outcome: Some(outcome),
                    metrics: None,
                    message: summary,
                }),
            )
            .await
    }

    pub(crate) fn rebind(&mut self, events: &AgentEventSink) -> AgentResult<()> {
        for entry in &mut self.entries {
            entry.handle = events.resume_message(entry.handle.message_id())?;
            entry.block = events.resume_block(entry.block.message_id(), entry.block.block_id())?;
        }
        Ok(())
    }

    pub(crate) async fn finish(
        &mut self,
        events: &AgentEventSink,
        fallback_message_status: AgentMessageStatus,
        fallback_block_status: AgentMessageBlockStatus,
    ) -> AgentResult<()> {
        for entry in self.entries.drain(..) {
            let (message_status, block_status) = match entry.status {
                schema::CompactionStatus::Completed => (
                    AgentMessageStatus::Completed,
                    AgentMessageBlockStatus::Completed,
                ),
                schema::CompactionStatus::Failed => {
                    (AgentMessageStatus::Failed, AgentMessageBlockStatus::Failed)
                }
                schema::CompactionStatus::Cancelled => (
                    AgentMessageStatus::Cancelled,
                    AgentMessageBlockStatus::Cancelled,
                ),
                schema::CompactionStatus::InProgress | schema::CompactionStatus::Other(_) | _ => {
                    let (stage, outcome, message) =
                        if fallback_message_status == AgentMessageStatus::Completed {
                            (
                                ContextCompactionStage::Completed,
                                Some(ContextCompactionOutcome::Applied),
                                None,
                            )
                        } else {
                            (
                                ContextCompactionStage::Failed,
                                (fallback_message_status == AgentMessageStatus::Failed)
                                    .then_some(ContextCompactionOutcome::FailedProviderError),
                                entry.error.clone(),
                            )
                        };
                    events
                        .append_block_delta(
                            &entry.block,
                            AgentMessageBlockDeltaContent::ContextCompaction(
                                AgentContextCompactionDelta {
                                    stage: Some(stage),
                                    outcome,
                                    metrics: None,
                                    message,
                                },
                            ),
                        )
                        .await?;
                    (fallback_message_status, fallback_block_status)
                }
            };
            events.complete_block(&entry.block, block_status).await?;
            events
                .complete_message(&entry.handle, message_status)
                .await?;
        }
        Ok(())
    }
}

async fn start_entry(
    events: &AgentEventSink,
    id: Option<String>,
    trigger: ContextCompactionTrigger,
) -> AgentResult<CompactionEntry> {
    let handle = events.start_message(AgentMessageRole::Agent).await?;
    let block = events
        .start_block(
            &handle,
            AgentMessageBlockContent::ContextCompaction(AgentContextCompaction {
                trigger,
                stage: ContextCompactionStage::Preparing,
                outcome: None,
                metrics: None,
                message: None,
            }),
        )
        .await?;
    Ok(CompactionEntry {
        id,
        handle,
        block,
        status: schema::CompactionStatus::InProgress,
        summary: String::new(),
        error: None,
    })
}

fn map_status(
    status: &schema::CompactionStatus,
    has_summary: bool,
) -> (ContextCompactionStage, Option<ContextCompactionOutcome>) {
    match status {
        schema::CompactionStatus::Completed => (
            ContextCompactionStage::Completed,
            Some(ContextCompactionOutcome::Applied),
        ),
        schema::CompactionStatus::Failed => (
            ContextCompactionStage::Failed,
            Some(ContextCompactionOutcome::FailedProviderError),
        ),
        schema::CompactionStatus::Cancelled => (ContextCompactionStage::Failed, None),
        schema::CompactionStatus::InProgress | schema::CompactionStatus::Other(_) | _ => (
            if has_summary {
                ContextCompactionStage::Summarizing
            } else {
                ContextCompactionStage::Preparing
            },
            None,
        ),
    }
}
