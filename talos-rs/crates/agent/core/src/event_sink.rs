use std::sync::Arc;

use chrono::Utc;
use tokio::sync::{mpsc, Mutex, Notify};
use uuid::Uuid;

use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockDelta, AgentMessageBlockDeltaContent, AgentMessageBlockStarted,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStarted, AgentMessageStatus,
    AgentRunMetrics, AgentTurnRef,
};
use talos_error::{ErrorCode, TalosError};

use crate::{
    AgentEventReducer, AgentMessageBlockHandle, AgentMessageHandle, AgentResult, AgentRunCheckpoint,
};

pub const AGENT_PROGRESS_EVENT_CAPACITY: usize = 256;

/// Stateless journal boundary injected by Service (`TurnOrchestrator`) into `AgentEventPipeline`.
/// Keeps `talos-agent` completely free of persistence/SQLite dependencies while preserving
/// exact persist-before-publish critical sections.
#[async_trait::async_trait]
pub trait ExecutionEventJournal: Send + Sync {
    async fn pending_steering(
        &self,
        session: &crate::AgentSessionContext,
        turn_id: &str,
    ) -> AgentResult<Vec<AgentMessage>>;
    async fn dispatch_steering(
        &self,
        session: &crate::AgentSessionContext,
        events: Vec<AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
    ) -> AgentResult<bool>;

    async fn admit(
        &self,
        session: &crate::AgentSessionContext,
        command: &agent_protocol::AgentExecutionCommand,
        events: Vec<AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
    ) -> AgentResult<()>;

    async fn append(
        &self,
        session: &crate::AgentSessionContext,
        events: Vec<AgentEvent>,
        checkpoint: &AgentRunCheckpoint,
        settlement: Option<agent_protocol::AgentExecutionSettlement>,
    ) -> AgentResult<()>;
}

mod live_action;
mod steering;
use live_action::{ActionReply, LiveAction};

struct AgentEventPipelineState {
    compacting: bool,
    may_have_steering: bool,
    live_action: Option<LiveAction>,
    reducer: AgentEventReducer,
    event_tx: mpsc::Sender<AgentEvent>,
    reservation: Option<AgentEventReservationState>,
    journal: Option<ExecutionJournal>,
}

impl AgentEventPipelineState {
    async fn commit_progress(
        &mut self,
        events: &[AgentEvent],
        reducer: AgentEventReducer,
    ) -> AgentResult<()> {
        if !events.is_empty() {
            if let Some(journal) = &self.journal {
                journal
                    .store
                    .append(
                        &journal.session,
                        events.to_vec(),
                        &reducer.checkpoint(),
                        None,
                    )
                    .await?;
            }
        }
        // Once durable, the whole sequence remains authoritative even if delivery is cancelled.
        self.reducer = reducer;
        Ok(())
    }
}

struct ExecutionJournal {
    store: Arc<dyn ExecutionEventJournal>,
    session: crate::AgentSessionContext,
}

struct AgentEventReservationState {
    reservation_id: String,
    previous_reducer: AgentEventReducer,
}

struct AgentEventPipelineInner {
    sink_id: String,
    resume_checkpoint: AgentRunCheckpoint,
    state: Mutex<AgentEventPipelineState>,
    progress_writer: Mutex<()>,
    reservation_changed: Notify,
}

impl AgentEventPipelineInner {
    async fn unreserved(&self) -> tokio::sync::MutexGuard<'_, AgentEventPipelineState> {
        loop {
            let notified = self.reservation_changed.notified();
            let state = self.state.lock().await;
            if state.reservation.is_none() {
                return state;
            }
            drop(state);
            notified.await;
        }
    }
}

/// Harness-owned lifecycle authority backing one Provider event sink.
///
/// Harness records admission and settlement events through this owner. The
/// Provider receives only `AgentEventSink`, which cannot create User or Turn
/// lifecycle events.
#[derive(Clone)]
pub struct AgentEventPipeline {
    inner: Arc<AgentEventPipelineInner>,
}

impl AgentEventPipeline {
    /// Create a fresh Turn pipeline and its restricted Provider sink.
    pub fn fresh(identity: AgentTurnRef) -> (Self, AgentEventSink, mpsc::Receiver<AgentEvent>) {
        Self::build(
            AgentEventReducer::new(identity),
            AgentRunCheckpoint {
                last_sequence: 0,
                messages: Vec::new(),
                metrics: AgentRunMetrics::default(),
            },
        )
    }

    /// Restore a continuation pipeline from its canonical checkpoint.
    pub fn resumed(
        identity: AgentTurnRef,
        checkpoint: AgentRunCheckpoint,
    ) -> AgentResult<(Self, AgentEventSink, mpsc::Receiver<AgentEvent>)> {
        let reducer = AgentEventReducer::from_checkpoint(identity, checkpoint.clone())?;
        Ok(Self::build(reducer, checkpoint))
    }

    /// Record one Harness-owned admission or settlement event without placing
    /// it on the progress channel.
    pub async fn record(&self, payload: AgentEventPayload) -> AgentResult<AgentEvent> {
        let mut state = self.inner.unreserved().await;
        let mut reducer = state.reducer.clone();
        let event = apply_event(&mut reducer, payload)?;
        state.reducer = reducer;
        Ok(event)
    }

    /// Commit admission before releasing the existing Provider start/input permit.
    pub async fn admit(
        &self,
        store: Arc<dyn ExecutionEventJournal>,
        session: crate::AgentSessionContext,
        command: &agent_protocol::AgentExecutionCommand,
        events: Vec<AgentEvent>,
    ) -> AgentResult<()> {
        let mut state = self.inner.state.lock().await;
        store
            .admit(&session, command, events, &state.reducer.checkpoint())
            .await?;
        if state.journal.is_none() {
            state.journal = Some(ExecutionJournal { store, session });
        }
        Ok(())
    }

    pub async fn restore_journal(
        &self,
        store: Arc<dyn ExecutionEventJournal>,
        session: crate::AgentSessionContext,
    ) {
        self.inner.state.lock().await.journal = Some(ExecutionJournal { store, session });
    }

    /// Persist a Service-prepared terminal or waiting settlement under the pipeline mutex.
    pub async fn persist_settlement(
        &self,
        event: &AgentEvent,
        settlement: agent_protocol::AgentExecutionSettlement,
    ) -> AgentResult<()> {
        let state = self.inner.state.lock().await;
        let Some(journal) = &state.journal else {
            return Ok(());
        };
        journal
            .store
            .append(
                &journal.session,
                vec![event.clone()],
                &state.reducer.checkpoint(),
                Some(settlement),
            )
            .await
    }

    /// Snapshot canonical reducer state after all recorded events.
    pub async fn checkpoint(&self) -> AgentRunCheckpoint {
        self.inner.state.lock().await.reducer.checkpoint()
    }

    pub async fn metrics(&self) -> AgentRunMetrics {
        self.inner.state.lock().await.reducer.metrics()
    }

    /// Close open message and block state after abnormal Provider cleanup.
    ///
    /// Closure snapshots are persisted and delivered before committing the terminal
    /// settlement through the same canonical reducer.
    pub async fn close_open_lifecycle(
        &self,
        message_status: AgentMessageStatus,
        block_status: AgentMessageBlockStatus,
    ) -> AgentResult<Vec<AgentEvent>> {
        let mut state = self.inner.unreserved().await;
        let mut next_reducer = state.reducer.clone();
        let events = next_reducer.close_open_lifecycle(message_status, block_status, now())?;
        state.commit_progress(&events, next_reducer).await?;
        let sender = state.event_tx.clone();
        let durable = state.journal.is_some();
        drop(state);
        for event in &events {
            if durable {
                // A cancelled slow projection can recover closure facts from the journal.
                let _ = sender.try_send(event.clone());
            } else {
                sender.send(event.clone()).await.map_err(|_| {
                    TalosError::new(
                        ErrorCode::InternalError,
                        "Agent progress event receiver was closed",
                    )
                })?;
            }
        }
        Ok(events)
    }

    /// Record one completed User message before the Provider can start.
    pub async fn record_user_message(&self, message: AgentMessage) -> AgentResult<Vec<AgentEvent>> {
        let mut state = self.inner.state.lock().await;
        if state.reservation.is_some() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent event pipeline already has a pending admission",
            ));
        }
        crate::event_admission::apply_user_message(&mut state.reducer, message)
    }

    /// Reserve a user message for immediate delivery or durable steering.
    ///
    /// Provider progress waits behind this reservation. Committing preserves
    /// the staged reducer state; dropping or aborting restores it.
    pub async fn reserve_input(
        &self,
        message: AgentMessage,
        steering: bool,
    ) -> AgentResult<(Vec<AgentEvent>, AgentEventReservation)> {
        let mut state = self.inner.unreserved().await;
        if state.compacting {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Wait for context compaction to finish.",
            ));
        }
        state.validate_live_response(&message)?;
        let previous_reducer = state.reducer.clone();
        let events = if steering {
            crate::event_admission::validate_completed_user_message(&message)?;
            let event = AgentEvent {
                identity: state.reducer.identity().clone(),
                sequence: state.reducer.next_sequence(),
                occurred_at: message.created_at,
                payload: AgentEventPayload::SteeringSubmitted(message),
            };
            state.reducer.apply(event.clone())?;
            state.may_have_steering = true;
            vec![event]
        } else {
            crate::event_admission::apply_user_message(&mut state.reducer, message)?
        };
        let reservation_id = format!("reservation_{}", Uuid::new_v4().simple());
        state.reservation = Some(AgentEventReservationState {
            reservation_id: reservation_id.clone(),
            previous_reducer,
        });
        Ok((
            events,
            AgentEventReservation {
                inner: self.inner.clone(),
                reservation_id: Some(reservation_id),
            },
        ))
    }

    /// Wait until the current admission reservation commits or aborts.
    pub async fn wait_until_unreserved(&self) {
        drop(self.inner.unreserved().await);
    }

    fn build(
        reducer: AgentEventReducer,
        resume_checkpoint: AgentRunCheckpoint,
    ) -> (Self, AgentEventSink, mpsc::Receiver<AgentEvent>) {
        let (event_tx, event_rx) = mpsc::channel(AGENT_PROGRESS_EVENT_CAPACITY);
        let inner = Arc::new(AgentEventPipelineInner {
            sink_id: format!("sink_{}", Uuid::new_v4().simple()),
            resume_checkpoint,
            state: Mutex::new(AgentEventPipelineState {
                may_have_steering: reducer.next_sequence() > 1,
                reducer,
                event_tx,
                reservation: None,
                live_action: None,
                compacting: false,
                journal: None,
            }),
            progress_writer: Mutex::new(()),
            reservation_changed: Notify::new(),
        });
        (
            Self {
                inner: inner.clone(),
            },
            AgentEventSink { inner },
            event_rx,
        )
    }
}

/// Opaque reducer reservation held by one TurnOrchestrator input admission.
pub struct AgentEventReservation {
    inner: Arc<AgentEventPipelineInner>,
    reservation_id: Option<String>,
}

impl AgentEventReservation {
    /// Persist and release one input reservation in the same reducer critical section.
    pub async fn commit_admitted(
        mut self,
        command: &agent_protocol::AgentExecutionCommand,
        events: Vec<AgentEvent>,
        deliver: impl FnOnce(Option<ActionReply>) -> AgentResult<()>,
    ) -> AgentResult<()> {
        let mut state = self.inner.state.lock().await;
        let reservation_id = self
            .reservation_id
            .as_ref()
            .expect("Agent reservation is consumed by value");
        if state
            .reservation
            .as_ref()
            .is_none_or(|reservation| &reservation.reservation_id != reservation_id)
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Agent input reservation changed before admission",
            ));
        }
        let journal = state
            .journal
            .as_ref()
            .ok_or_else(|| TalosError::internal("Agent input has no durable admission"))?;
        journal
            .store
            .admit(
                &journal.session,
                command,
                events,
                &state.reducer.checkpoint(),
            )
            .await?;
        // Commit the reducer even if cancellation raced with delivery.
        let reply = match command {
            agent_protocol::AgentExecutionCommand::Input { params }
                if params.input.user_action_response().is_some() =>
            {
                state.live_action.take().and_then(|live| live.reply)
            }
            _ => None,
        };
        let result = deliver(reply);
        state.reservation.take();
        self.reservation_id.take();
        drop(state);
        self.inner.reservation_changed.notify_waiters();
        result
    }

    /// Commit an in-memory reservation in pipeline unit tests.
    #[cfg(test)]
    pub(crate) async fn commit(mut self) -> AgentResult<()> {
        let reservation_id = self
            .reservation_id
            .take()
            .expect("Agent event reservation is consumed by value");
        finish_reservation(&self.inner, &reservation_id, ReservationDisposition::Commit).await
    }
}

impl std::fmt::Debug for AgentEventReservation {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter.write_str("AgentEventReservation")
    }
}

impl Drop for AgentEventReservation {
    fn drop(&mut self) {
        let Some(reservation_id) = self.reservation_id.take() else {
            return;
        };
        let inner = self.inner.clone();
        let task = tokio::spawn(async move {
            let _ =
                finish_reservation(&inner, &reservation_id, ReservationDisposition::Abort).await;
        });
        drop(task);
    }
}

/// Provider-restricted typed capability for canonical message and metrics events.
#[derive(Clone)]
pub struct AgentEventSink {
    inner: Arc<AgentEventPipelineInner>,
}

impl AgentEventSink {
    /// Start an Agent, Tool, or System message and return its scoped handle.
    pub async fn start_message(&self, role: AgentMessageRole) -> AgentResult<AgentMessageHandle> {
        if role == AgentMessageRole::User {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Provider event sink cannot create User messages",
            ));
        }
        let message_id = format!("message_{}", Uuid::new_v4().simple());
        let message = AgentMessage {
            message_id: message_id.clone(),
            turn_id: self.identity().await.turn_id,
            role,
            status: AgentMessageStatus::InProgress,
            blocks: Vec::new(),
            created_at: now(),
            completed_at: None,
        };
        self.emit(AgentEventPayload::MessageStarted(AgentMessageStarted {
            message,
        }))
        .await?;
        Ok(AgentMessageHandle {
            sink_id: self.inner.sink_id.clone(),
            message_id,
        })
    }

    /// Restore a message handle only when the checkpoint keeps it open.
    pub fn resume_message(&self, message_id: &str) -> AgentResult<AgentMessageHandle> {
        let message = self
            .inner
            .resume_checkpoint
            .messages
            .iter()
            .find(|message| message.message_id == message_id)
            .ok_or_else(|| {
                TalosError::new(ErrorCode::Conflict, "resumed Agent message does not exist")
            })?;
        if message.role == AgentMessageRole::User
            || message.status != AgentMessageStatus::InProgress
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "resumed Agent message is not Provider-owned and open",
            ));
        }
        Ok(AgentMessageHandle {
            sink_id: self.inner.sink_id.clone(),
            message_id: message_id.to_string(),
        })
    }

    /// Restore open Tool call handles from one Provider-owned checkpoint message.
    /// Completed calls are excluded so the Provider can resume only unfinished work.
    pub fn resume_open_tool_calls(
        &self,
        message: &AgentMessageHandle,
    ) -> AgentResult<Vec<(String, AgentMessageBlockHandle)>> {
        self.validate_message_handle(message)?;
        let checkpoint_message = self
            .inner
            .resume_checkpoint
            .messages
            .iter()
            .find(|candidate| candidate.message_id == message.message_id)
            .ok_or_else(|| {
                TalosError::new(ErrorCode::Conflict, "resumed Agent message does not exist")
            })?;
        Ok(checkpoint_message
            .blocks
            .iter()
            .filter_map(|block| match &block.content {
                AgentMessageBlockContent::ToolCall(call)
                    if matches!(
                        block.status,
                        AgentMessageBlockStatus::Running | AgentMessageBlockStatus::WaitingForInput
                    ) =>
                {
                    Some((
                        call.call_id.clone(),
                        AgentMessageBlockHandle {
                            sink_id: message.sink_id.clone(),
                            message_id: message.message_id.clone(),
                            block_id: block.block_id.clone(),
                        },
                    ))
                }
                _ => None,
            })
            .collect())
    }

    /// Start one typed block inside an open Provider-owned message.
    pub async fn start_block(
        &self,
        message: &AgentMessageHandle,
        content: AgentMessageBlockContent,
    ) -> AgentResult<AgentMessageBlockHandle> {
        self.validate_message_handle(message)?;
        let block_id = format!("block_{}", Uuid::new_v4().simple());
        let block = AgentMessageBlock {
            block_id: block_id.clone(),
            status: AgentMessageBlockStatus::Running,
            content,
            started_at: now(),
            completed_at: None,
        };
        self.emit(AgentEventPayload::MessageBlockStarted(
            AgentMessageBlockStarted {
                message_id: message.message_id.clone(),
                block,
            },
        ))
        .await?;
        Ok(AgentMessageBlockHandle {
            sink_id: self.inner.sink_id.clone(),
            message_id: message.message_id.clone(),
            block_id,
        })
    }

    /// Restore a block handle only when the checkpoint keeps it open.
    pub fn resume_block(
        &self,
        message_id: &str,
        block_id: &str,
    ) -> AgentResult<AgentMessageBlockHandle> {
        let message = self
            .inner
            .resume_checkpoint
            .messages
            .iter()
            .find(|message| message.message_id == message_id)
            .ok_or_else(|| {
                TalosError::new(ErrorCode::Conflict, "resumed Agent message does not exist")
            })?;
        let block = message
            .blocks
            .iter()
            .find(|block| block.block_id == block_id)
            .ok_or_else(|| {
                TalosError::new(ErrorCode::Conflict, "resumed Agent block does not exist")
            })?;
        if !matches!(
            block.status,
            AgentMessageBlockStatus::Running | AgentMessageBlockStatus::WaitingForInput
        ) {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "resumed Agent block is not open",
            ));
        }
        Ok(AgentMessageBlockHandle {
            sink_id: self.inner.sink_id.clone(),
            message_id: message_id.to_string(),
            block_id: block_id.to_string(),
        })
    }

    /// Append one kind-checked delta to an open block.
    pub async fn append_block_delta(
        &self,
        block: &AgentMessageBlockHandle,
        delta: AgentMessageBlockDeltaContent,
    ) -> AgentResult<()> {
        self.append_deltas(block, [delta]).await
    }

    /// Commit consecutive text fragments of one block together, retaining each event.
    pub async fn append_text_deltas(
        &self,
        block: &AgentMessageBlockHandle,
        fragments: Vec<String>,
    ) -> AgentResult<()> {
        self.append_deltas(
            block,
            fragments
                .into_iter()
                .map(AgentMessageBlockDeltaContent::Text),
        )
        .await
    }

    async fn append_deltas(
        &self,
        block: &AgentMessageBlockHandle,
        deltas: impl IntoIterator<Item = AgentMessageBlockDeltaContent>,
    ) -> AgentResult<()> {
        self.validate_block_handle(block)?;
        let payloads = deltas.into_iter().map(|delta| {
            AgentEventPayload::MessageBlockDelta(AgentMessageBlockDelta {
                message_id: block.message_id.clone(),
                block_id: block.block_id.clone(),
                delta,
            })
        });
        self.record_progress(payloads, None).await
    }

    /// Replace the complete content of an open message, including clearing all blocks.
    /// Returned handles refer to the replacement blocks; previous block handles are obsolete.
    pub async fn replace_message_blocks(
        &self,
        message: &AgentMessageHandle,
        contents: Vec<AgentMessageBlockContent>,
    ) -> AgentResult<Vec<AgentMessageBlockHandle>> {
        self.validate_message_handle(message)?;
        let blocks: Vec<_> = contents
            .into_iter()
            .map(|content| AgentMessageBlock {
                block_id: format!("block_{}", Uuid::new_v4().simple()),
                status: AgentMessageBlockStatus::Running,
                content,
                started_at: now(),
                completed_at: None,
            })
            .collect();
        let handles = blocks
            .iter()
            .map(|block| AgentMessageBlockHandle {
                sink_id: self.inner.sink_id.clone(),
                message_id: message.message_id.clone(),
                block_id: block.block_id.clone(),
            })
            .collect();
        let snapshot = self
            .inner
            .state
            .lock()
            .await
            .reducer
            .message_blocks_snapshot(&message.message_id, blocks)?;
        self.emit(AgentEventPayload::MessageSnapshot(snapshot))
            .await?;
        Ok(handles)
    }

    /// Complete one block with a terminal lifecycle status.
    pub async fn complete_block(
        &self,
        block: &AgentMessageBlockHandle,
        status: AgentMessageBlockStatus,
    ) -> AgentResult<()> {
        self.validate_block_handle(block)?;
        let completed_at = now();
        let snapshot = {
            let state = self.inner.state.lock().await;
            state.reducer.completed_block_snapshot(
                &block.message_id,
                &block.block_id,
                status,
                completed_at,
            )?
        };
        self.emit(AgentEventPayload::MessageBlockCompleted(
            talos_agent_api::AgentMessageBlockCompleted {
                message_id: block.message_id.clone(),
                block: snapshot,
            },
        ))
        .await?;
        Ok(())
    }

    /// Complete one message with a terminal lifecycle status.
    pub async fn complete_message(
        &self,
        message: &AgentMessageHandle,
        status: AgentMessageStatus,
    ) -> AgentResult<()> {
        self.validate_message_handle(message)?;
        let snapshot = {
            let state = self.inner.state.lock().await;
            state
                .reducer
                .completed_message_snapshot(&message.message_id, status, now())?
        };
        self.emit(AgentEventPayload::MessageCompleted(snapshot))
            .await?;
        Ok(())
    }

    /// Publish a cumulative metrics snapshot.
    pub async fn update_metrics(&self, metrics: AgentRunMetrics) -> AgentResult<()> {
        self.emit(AgentEventPayload::MetricsUpdated(metrics)).await
    }

    async fn emit(&self, payload: AgentEventPayload) -> AgentResult<()> {
        self.record_progress([payload], None).await
    }

    async fn record_progress(
        &self,
        payloads: impl IntoIterator<Item = AgentEventPayload>,
        action: Option<LiveAction>,
    ) -> AgentResult<()> {
        // Keep cloned publishers in commit order without holding the reducer while sending.
        let _writer = self.inner.progress_writer.lock().await;
        let mut state = self.inner.unreserved().await;
        let mut reducer = state.reducer.clone();
        let events = payloads
            .into_iter()
            .map(|payload| apply_event(&mut reducer, payload))
            .collect::<AgentResult<Vec<_>>>()?;
        if action.is_some() && state.live_action.is_some() {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "A live action is already pending",
            ));
        }
        state.commit_progress(&events, reducer).await?;
        if let Some(action) = action {
            state.live_action = Some(action);
        }
        let sender = state.event_tx.clone();
        let durable = state.journal.is_some();
        drop(state);
        for event in events {
            if sender.send(event).await.is_err() && !durable {
                return Err(TalosError::new(
                    ErrorCode::InternalError,
                    "Agent progress event receiver was closed",
                ));
            }
        }
        Ok(())
    }

    async fn identity(&self) -> AgentTurnRef {
        self.inner.state.lock().await.reducer.identity().clone()
    }

    fn validate_message_handle(&self, handle: &AgentMessageHandle) -> AgentResult<()> {
        if handle.sink_id == self.inner.sink_id {
            return Ok(());
        }
        Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent message handle belongs to another event sink",
        ))
    }

    fn validate_block_handle(&self, handle: &AgentMessageBlockHandle) -> AgentResult<()> {
        if handle.sink_id == self.inner.sink_id {
            return Ok(());
        }
        Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent block handle belongs to another event sink",
        ))
    }
}

#[derive(Clone, Copy)]
enum ReservationDisposition {
    #[cfg(test)]
    Commit,
    Abort,
}

fn apply_event(
    reducer: &mut AgentEventReducer,
    payload: AgentEventPayload,
) -> AgentResult<AgentEvent> {
    let event = AgentEvent {
        identity: reducer.identity().clone(),
        sequence: reducer.next_sequence(),
        occurred_at: now(),
        payload,
    };
    reducer.apply(event.clone())?;
    Ok(event)
}

async fn finish_reservation(
    inner: &Arc<AgentEventPipelineInner>,
    reservation_id: &str,
    disposition: ReservationDisposition,
) -> AgentResult<()> {
    let mut state = inner.state.lock().await;
    let reservation = state.reservation.take().ok_or_else(|| {
        TalosError::new(
            ErrorCode::Conflict,
            "Agent event reservation is no longer active",
        )
    })?;
    if reservation.reservation_id != reservation_id {
        state.reservation = Some(reservation);
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Agent event reservation identity does not match",
        ));
    }
    if matches!(disposition, ReservationDisposition::Abort) {
        state.reducer = reservation.previous_reducer;
    }
    drop(state);
    inner.reservation_changed.notify_waiters();
    Ok(())
}

fn now() -> i64 {
    Utc::now().timestamp()
}

#[cfg(test)]
#[path = "event_sink_tests.rs"]
mod tests;
