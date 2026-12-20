//! One product ingestion path for both live delivery and cursor recovery.
use super::AgentExecutionDriver;
use agent_protocol::{AgentExecutionSettlement, AgentSessionContext, AgentSessionEventsParams};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::WorkerProjectionParams;

impl AgentExecutionDriver {
    pub(crate) async fn project_worker(&self, session: &AgentSessionContext) -> TalosResult<()> {
        self.project_worker_through(session, None).await
    }

    pub(crate) async fn project_worker_through(
        &self,
        session: &AgentSessionContext,
        cutoff: Option<i64>,
    ) -> TalosResult<()> {
        let record = self
            .sessions
            .load_record(&session.session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::SessionNotFound, "Session is unavailable.")
            })?;
        loop {
            let after = self
                .execution_store
                .worker_event_cursor(&session.session_id)
                .await?;
            if cutoff.is_some_and(|end| after.as_ref().map_or(0, |cursor| cursor.offset) >= end) {
                return Ok(());
            }
            let mut page = self
                .coordinator
                .read_session_events(AgentSessionEventsParams {
                    session: session.clone(),
                    after_cursor: after.clone(),
                    limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
                })
                .await?;
            if let Some(end) = cutoff {
                page.events.retain(|fact| fact.cursor.offset <= end);
                let last = page.events.last().ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::Conflict,
                        "Worker replay ended before the copied Fork boundary.",
                    )
                })?;
                page.next_cursor = last.cursor.clone();
                page.has_more = page.next_cursor.offset < end;
                page.active_turn = None;
            }
            // A lost Spawn response must replay directory discovery before cursor advance.
            // Resolve identities from the Worker tree, never from untrusted tool content.
            if cutoff.is_none() {
                let (spawned, started) = referenced_children(&page.events);
                if !spawned.is_empty() {
                    let children = self
                        .sessions
                        .refresh_child_directory(&record, Some(spawned))
                        .await?;
                    // Only new admissions need an observer. Listing a tree must
                    // not start a separate reader for every descendant.
                    if let Some(turns) =
                        self.child_observer.get().and_then(std::sync::Weak::upgrade)
                    {
                        for child in children {
                            if started.contains(child.id.as_str())
                                && !self.has_live_execution(&child.id)
                            {
                                turns.observe_worker(&child, u64::MAX);
                            }
                        }
                    }
                }
            }
            let more = page.has_more;
            let commit = self
                .execution_store
                .project_worker_events(WorkerProjectionParams {
                    execution_node_id: record.execution_node_id.clone(),
                    session_id: session.session_id.clone(),
                    after_cursor: after,
                    page,
                })
                .await?;
            let changed = !commit.events.is_empty();
            let identity = commit
                .events
                .last()
                .map(|record| record.event.identity.clone());
            self.event_service.publish_committed(commit.events);
            if changed {
                if let Err(error) = self
                    .event_service
                    .publish_active_turn(&session.session_id)
                    .await
                {
                    if let Some(identity) = identity {
                        self.report_warning(&identity, error).await;
                    } else {
                        return Err(error);
                    }
                }
            }
            if !more {
                return Ok(());
            }
        }
    }

    /// A continuation must not recover a prior waiting receipt on the same Turn.
    /// An interrupt without a live admission requires a terminal receipt.
    pub(in crate::turn) async fn recovered_worker_settlement(
        &self,
        identity: &AgentTurnRef,
        admitted_through: Option<u64>,
        original: &TalosError,
    ) -> TalosResult<agent_protocol::AgentRunSettlement> {
        let record = self
            .sessions
            .load_record(&identity.session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::SessionNotFound, "Session is unavailable.")
            })?;
        let session = self.sessions.build_agent_session_context(&record).await?;
        for _ in 0..50 {
            self.project_worker(&session).await?;
            for fact in self
                .execution_store
                .pending_worker_settlements(&identity.session_id)
                .await?
                .into_iter()
                .rev()
            {
                let event = fact.record.event;
                if event.identity != *identity
                    || match admitted_through {
                        Some(sequence) => event.sequence <= sequence,
                        None => !event.payload.is_terminal(),
                    }
                {
                    continue;
                }
                return Ok(match fact.settlement {
                    AgentExecutionSettlement::WaitingForInput { metrics } => {
                        agent_protocol::AgentRunSettlement::WaitingForInput { event, metrics }
                    }
                    AgentExecutionSettlement::Finished { metrics, .. } => {
                        let result = match &event.payload {
                            AgentEventPayload::TurnFailed(failed) => {
                                Err(failed.error.clone().into())
                            }
                            _ => Ok(()),
                        };
                        agent_protocol::AgentRunSettlement::Finished {
                            event,
                            metrics,
                            result,
                        }
                    }
                });
            }
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        }
        Err(original
            .clone()
            .context("Worker execution has not yet published a settlement"))
    }
}

fn referenced_children(
    events: &[agent_protocol::AgentCommittedEvent],
) -> (
    std::collections::HashSet<&str>,
    std::collections::HashSet<&str>,
) {
    use talos_agent_api::AgentMessageBlockContent;
    use talos_types::{CollaborationToolResult, TalosContentItem};

    let mut started = std::collections::HashSet::new();
    let mut ids = std::collections::HashSet::new();
    for fact in events {
        let AgentEventPayload::MessageCompleted(message) = &fact.event.payload else {
            continue;
        };
        for block in &message.blocks {
            let AgentMessageBlockContent::ToolResult(tool) = &block.content else {
                continue;
            };
            for item in &tool.content {
                let TalosContentItem::SubagentResult { result } = item else {
                    continue;
                };
                use CollaborationToolResult::*;
                let child = match result {
                    SpawnAgent(item) => &item.subagent,
                    SendMessage(item) => &item.subagent,
                    WaitAgent(item) | InterruptAgent(item) | FollowupTask(item) => &item.subagent,
                    ListAgents(tree) => {
                        let mut pending = tree.children.iter().collect::<Vec<_>>();
                        while let Some(node) = pending.pop() {
                            ids.insert(node.snapshot.subagent.session_id.as_str());
                            pending.extend(&node.children);
                        }
                        continue;
                    }
                };
                ids.insert(child.session_id.as_str());
                if matches!(result, SpawnAgent(_) | FollowupTask(_)) {
                    started.insert(child.session_id.as_str());
                }
            }
        }
    }
    (ids, started)
}
