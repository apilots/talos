//! One product ingestion path for both live delivery and cursor recovery.
use super::driver::ActiveTimelineStream;
use super::AgentExecutionDriver;
use agent_protocol::{AgentSessionContext, AgentSessionEventsParams};
use talos_agent_api::{AgentEventPayload, AgentTurnRef};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::session::AgentEventRecord;

enum DeliverySettlementMode<'a> {
    Through(Option<i64>),
    Progress {
        identity: &'a AgentTurnRef,
        admitted_through: u64,
    },
    Final {
        active: &'a ActiveTimelineStream,
        terminal_finished: bool,
    },
}

impl AgentExecutionDriver {
    pub(crate) async fn deliver_events(&self, session: &AgentSessionContext) -> TalosResult<()> {
        self.deliver_with_mode(session, DeliverySettlementMode::Through(None))
            .await
    }

    pub(crate) async fn deliver_through(
        &self,
        session: &AgentSessionContext,
        cutoff: Option<i64>,
    ) -> TalosResult<()> {
        self.deliver_with_mode(session, DeliverySettlementMode::Through(cutoff))
            .await
    }

    pub(super) async fn deliver_progress_events(
        &self,
        session: &AgentSessionContext,
        identity: &AgentTurnRef,
        admitted_through: u64,
    ) -> TalosResult<()> {
        self.deliver_with_mode(
            session,
            DeliverySettlementMode::Progress {
                identity,
                admitted_through,
            },
        )
        .await
    }

    pub(super) async fn deliver_final_events(
        &self,
        session: &AgentSessionContext,
        active: &ActiveTimelineStream,
        terminal_finished: bool,
    ) -> TalosResult<()> {
        self.deliver_with_mode(
            session,
            DeliverySettlementMode::Final {
                active,
                terminal_finished,
            },
        )
        .await
    }

    fn release_before_publish(&self, active: &ActiveTimelineStream, terminal_finished: bool) {
        if terminal_finished {
            active.terminal_commit_tx.send_replace(true);
        }
        self.remove_stream(active);
    }

    async fn deliver_with_mode(
        &self,
        session: &AgentSessionContext,
        mode: DeliverySettlementMode<'_>,
    ) -> TalosResult<()> {
        #[cfg(all(
            test,
            any(
                feature = "acp-codex",
                feature = "acp-antigravity",
                feature = "acp-pi",
                feature = "acp-claude"
            )
        ))]
        if !self
            .product_attached
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Ok(());
        }
        let cutoff = match mode {
            DeliverySettlementMode::Through(cutoff) => cutoff,
            DeliverySettlementMode::Progress { .. } | DeliverySettlementMode::Final { .. } => None,
        };
        let record = self
            .sessions
            .load_binding(&session.session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(ErrorCode::SessionNotFound, "Session is unavailable.")
            })?;
        let mut replayed_rewind = false;
        loop {
            let after = self
                .event_service
                .delivery_cursor(&session.session_id)
                .await?;
            if cutoff.is_some_and(|end| after.as_ref().map_or(0, |cursor| cursor.offset) >= end) {
                return Ok(());
            }
            let requested = after.as_ref().map_or(0, |cursor| cursor.offset);
            let mut page = self
                .read_session_events(AgentSessionEventsParams {
                    session: session.clone(),
                    after_cursor: after.clone(),
                    limit: agent_protocol::MAX_EXECUTION_PAGE_EVENTS,
                })
                .await?;
            let generation = page.next_cursor.generation;
            if let Some(end) = cutoff {
                page.events.retain(|fact| fact.cursor.offset <= end);
                let last = page.events.last().ok_or_else(|| {
                    TalosError::new(
                        ErrorCode::Conflict,
                        "Execution replay ended before the copied Fork boundary.",
                    )
                })?;
                page.next_cursor = last.cursor.clone();
                page.has_more = page.next_cursor.offset < end;
                page.active_turn = None;
            }
            if let DeliverySettlementMode::Progress {
                identity,
                admitted_through,
            } = mode
            {
                if let Some(held_index) = page.events.iter().position(|fact| {
                    fact.settlement.is_some()
                        && fact.event.identity == *identity
                        && fact.event.sequence > admitted_through
                }) {
                    if held_index == 0 {
                        return Ok(());
                    }
                    page.events.truncate(held_index);
                    page.next_cursor = page.events[held_index - 1].cursor.clone();
                    page.has_more = false;
                    page.active_turn = None;
                }
            }
            // A lost Spawn response must replay directory discovery before cursor advance.
            // Resolve identities from the execution tree, never from untrusted tool content.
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
                        for (child, _) in children {
                            if started.contains(child.id.as_str())
                                && !self.has_delivery_stream(&child.id)
                            {
                                turns.observe_execution(&child, u64::MAX);
                            }
                        }
                    }
                }
            }
            let more = page.has_more;
            let positions = if self.event_service.sessions.is_some() && !page.events.is_empty() {
                let rows = self
                    .event_service
                    .timeline(
                        &session.session_id,
                        agent_protocol::SessionTimelineRequest {
                            after_execution_event_offset: Some(requested),
                            through_execution_event_offset: Some(page.next_cursor.offset),
                            ..Default::default()
                        },
                    )
                    .await?
                    .positions;
                if rows.len() != page.events.len()
                    || rows.iter().zip(&page.events).any(|(row, f)| {
                        row.execution_event_offset != Some(f.cursor.offset)
                            || row.turn_id != f.event.identity.turn_id
                            || row.sequence != Some(f.event.sequence)
                    })
                {
                    return Err(TalosError::new(
                        ErrorCode::EventCursorExpired,
                        "Timeline changed during delivery.",
                    ));
                }
                Some(rows)
            } else {
                None
            };
            page.validate(&session.session_id, after.as_ref())?;
            if page.events.is_empty() {
                if let DeliverySettlementMode::Final {
                    active,
                    terminal_finished,
                } = mode
                {
                    self.release_before_publish(active, terminal_finished);
                }
                return Ok(());
            }
            let progress = match self
                .event_service
                .timeline(
                    &session.session_id,
                    agent_protocol::SessionTimelineRequest {
                        delivery: true,
                        generation,
                        after_execution_event_offset: Some(requested),
                        acknowledge_offset: Some(page.next_cursor.offset),
                        ..Default::default()
                    },
                )
                .await
            {
                // Recovery can rewind delivery between reading a page and acknowledging it.
                // Re-read once from the execution store, never acknowledge across a gap.
                Err(error)
                    if !replayed_rewind && requested > 0 && error.is_code(ErrorCode::Conflict) =>
                {
                    let current = self
                        .event_service
                        .delivery_cursor(&session.session_id)
                        .await?;
                    if current.is_some_and(|c| c.generation != generation || c.offset >= requested)
                    {
                        return Err(error);
                    }
                    replayed_rewind = true;
                    continue;
                }
                result => result?,
            };
            let previous = progress.previous_offset.unwrap_or_default();
            let mut events: Vec<_> = page
                .events
                .into_iter()
                .filter(|fact| fact.cursor.offset > previous)
                .map(|fact| AgentEventRecord {
                    event_seq: fact.cursor.offset,
                    persisted_at: fact.event.occurred_at,
                    event: fact.event,
                })
                .collect();
            if let Some(rows) = positions {
                for (event, row) in events.iter_mut().rev().zip(rows.iter().rev()) {
                    event.event_seq = row.event_seq;
                    event.persisted_at = row.persisted_at;
                }
            }
            let changed = !events.is_empty();
            let identity = events.last().map(|record| record.event.identity.clone());
            if !more {
                if let DeliverySettlementMode::Final {
                    active,
                    terminal_finished,
                } = mode
                {
                    self.release_before_publish(active, terminal_finished);
                }
            }
            self.event_service.publish_committed(events);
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
