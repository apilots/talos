//! Shared synthetic Worker facts for product-side projection tests.
use crate::session::{
    AgentExecutionStore, CommandLease, DatabaseSessionStore, SessionStore, WorkerProjectionParams,
};
use agent_protocol::{
    AgentCommittedEvent, AgentExecutionPurpose, AgentExecutionSettlement, AgentSessionEventCursor,
    AgentSessionEventsResult,
};
use talos_agent_api::{AgentEvent, AgentEventPayload, AgentMessageRole, AgentRunMetrics};
use talos_error::{TalosError, TalosResult};

pub struct TestWorkerEvents {
    pub events: Vec<AgentEvent>,
    pub metrics: Option<AgentRunMetrics>,
    pub command: Option<CommandLease>,
    pub automation_origin: Option<talos_types::AutomationTurnOrigin>,
    pub purpose: AgentExecutionPurpose,
    pub after_cursor: Option<Option<AgentSessionEventCursor>>,
    pub history_supplement: Option<talos_agent_api::trajectory::SessionHistorySupplement>,
}
impl TestWorkerEvents {
    pub fn new(events: Vec<AgentEvent>) -> Self {
        Self {
            events,
            metrics: None,
            command: None,
            automation_origin: None,
            purpose: AgentExecutionPurpose::Turn,
            after_cursor: None,
            history_supplement: None,
        }
    }
}

pub use crate::session::WorkerProjectionCommit;

pub fn last_projected_event(commit: WorkerProjectionCommit) -> crate::session::AgentEventRecord {
    commit
        .events
        .into_iter()
        .last()
        .expect("terminal Worker projection")
}

pub trait ProjectTestWorkerEvents {
    /// Reproduce a pre-cutover SQL history for tests of the legacy reader.
    fn seed_legacy_events(
        &self,
        batch: TestWorkerEvents,
    ) -> impl std::future::Future<Output = TalosResult<WorkerProjectionCommit>> + Send;
    fn project_test_events(
        &self,
        batch: TestWorkerEvents,
    ) -> impl std::future::Future<Output = TalosResult<WorkerProjectionCommit>> + Send;
}
impl ProjectTestWorkerEvents for DatabaseSessionStore {
    async fn seed_legacy_events(
        &self,
        batch: TestWorkerEvents,
    ) -> TalosResult<WorkerProjectionCommit> {
        self.project_test_events(batch).await
    }

    async fn project_test_events(
        &self,
        batch: TestWorkerEvents,
    ) -> TalosResult<WorkerProjectionCommit> {
        let first = batch
            .events
            .first()
            .ok_or_else(|| TalosError::internal("Worker fixture needs events"))?;
        let session_id = first.identity.session_id.clone();
        let session = self
            .get_session_record(&session_id)
            .await?
            .ok_or_else(|| TalosError::internal("Worker fixture needs a product Session"))?;
        let after_cursor = match batch.after_cursor {
            Some(cursor) => cursor,
            None => self.worker_event_cursor(&session_id).await?,
        };
        let generation = self
            .history_generation(&session_id)
            .await?
            .unwrap_or_default();
        let offset = after_cursor.as_ref().map_or(0, |cursor| cursor.offset);
        let events = batch
            .events
            .into_iter()
            .enumerate()
            .map(|(index, event)| {
                let user_message = match &event.payload {
                    AgentEventPayload::MessageCompleted(message)
                        if message.role == AgentMessageRole::User =>
                    {
                        Some(message)
                    }
                    _ => None,
                };
                let automation_input = user_message.and_then(|message| {
                    batch.automation_origin.clone().map(|origin| {
                        talos_types::AutomationInputOrigin {
                            message_id: message.message_id.clone(),
                            origin,
                        }
                    })
                });
                let command = user_message.and(batch.command.as_ref()).map(|lease| {
                    agent_protocol::AgentCommandIdentity {
                        command: lease.command,
                        idempotency_key: lease.idempotency_key.clone(),
                        request_id: lease.request_id.clone(),
                    }
                });
                let metrics = batch.metrics.clone().unwrap_or_default();
                let settlement = match &event.payload {
                    AgentEventPayload::WaitingForInput(_) => {
                        Some(AgentExecutionSettlement::WaitingForInput { metrics })
                    }
                    payload if payload.is_terminal() => Some(AgentExecutionSettlement::Finished {
                        missing_registration: None,
                        metrics,
                        memory_usage: vec![],
                    }),
                    _ => None,
                };
                let history_supplement = event
                    .payload
                    .is_terminal()
                    .then(|| batch.history_supplement.clone())
                    .flatten();
                AgentCommittedEvent {
                    cursor: AgentSessionEventCursor {
                        session_id: session_id.clone(),
                        generation,
                        offset: offset + index as i64 + 1,
                    },
                    event,
                    settlement,
                    execution_purpose: batch.purpose,
                    automation_input,
                    command,
                    execution_model: session
                        .conf
                        .model_selection
                        .as_ref()
                        .map(|selection| selection.model_ref.clone()),
                    history_supplement,
                }
            })
            .collect::<Vec<_>>();
        let next_cursor = events
            .last()
            .expect("nonempty Worker fixture")
            .cursor
            .clone();
        let commit = self
            .project_worker_events(WorkerProjectionParams {
                execution_node_id: session.execution_node_id,
                session_id,
                after_cursor,
                page: AgentSessionEventsResult {
                    events,
                    next_cursor,
                    has_more: false,
                    active_turn: None,
                },
            })
            .await?;
        Ok(commit)
    }
}

/// Minimal product binding for tests that only inspect synthetic Worker facts.
pub fn test_session_record(session_id: &str) -> crate::session::SessionRecord {
    crate::session::SessionRecord {
        session_kind: talos_types::SessionKind::Standard,
        id: session_id.into(),
        agent_id: "default".into(),
        execution_node_id: "embedded".into(),
        tree_identity: talos_types::SessionTreeIdentity::Primary,
        workspace_id: "default".into(),
        title: talos_types::DEFAULT_SESSION_TITLE.into(),
        user_id: "user-1".into(),
        source_type: talos_types::talos::SessionSourceType::System,
        source_provider: talos_types::talos::SessionSourceProvider::System,
        channel_id: None,
        thread_id: None,
        environment: None,
        created_at: 1,
        last_activity: 1,
        message_count: 0,
        latest_turn_seq: 0,
        memory_processed_until_event_seq: 0,
        usage: talos_types::SessionUsage::default(),
        conf: talos_types::SessionConf::default(),
        project_id: None,
        current_directory: None,
        pinned: false,
    }
}

/// Install the test-only journal used by legacy product-facing fixtures.
pub(crate) async fn init_journal(storage: &dyn talos_storage::Storage) -> TalosResult<()> {
    storage
        .execute(
            "CREATE TABLE IF NOT EXISTS fixture_events (
          event_seq INTEGER PRIMARY KEY AUTOINCREMENT, session_id TEXT NOT NULL,
          turn_id TEXT NOT NULL, sequence INTEGER, occurred_at INTEGER NOT NULL,
          persisted_at INTEGER NOT NULL, payload_json TEXT NOT NULL,
          history_generation INTEGER NOT NULL, placement_stage TEXT,
          UNIQUE(session_id,history_generation,turn_id,sequence)
        )",
            &[],
        )
        .await?;
    storage
        .execute(
            "CREATE VIEW IF NOT EXISTS fixture_visible AS
         SELECT e.* FROM fixture_events e JOIN sessions s ON s.session_key=e.session_id
         AND s.history_generation=e.history_generation",
            &[],
        )
        .await?;
    Ok(())
}

/// Store synthetic Worker facts for tests that have no Worker journal.
pub(crate) async fn record_fixture(
    store: &DatabaseSessionStore,
    commit: &mut WorkerProjectionCommit,
) -> TalosResult<()> {
    use crate::sqlite_helpers::{encode_json, StorageRowExt, StorageTxQueryExt};
    if commit.events.is_empty() {
        return Ok(());
    }
    let mut tx = store.storage.begin_transaction().await?;
    for record in &mut commit.events {
        let event = &record.event;
        let payload = encode_json(&event.payload, "fixture event")?;
        let row = tx.query_opt(
            "INSERT INTO fixture_events(session_id,turn_id,sequence,occurred_at,persisted_at,payload_json,history_generation)
             SELECT ?,?,?,?,?,?,history_generation FROM sessions WHERE session_key=?
             ON CONFLICT(session_id,history_generation,turn_id,sequence) DO NOTHING RETURNING event_seq",
            &[&event.identity.session_id, &event.identity.turn_id, &event.sequence.to_string(),
              &event.occurred_at.to_string(), &record.persisted_at.to_string(), &payload, &event.identity.session_id],
        ).await?;
        if let Some(row) = row {
            record.event_seq = row.req_i64("event_seq", "fixture event")?;
        } else {
            let row = tx.query_opt(
                "SELECT event_seq FROM fixture_visible WHERE session_id=? AND turn_id=? AND sequence=?",
                &[&event.identity.session_id,&event.identity.turn_id,&event.sequence.to_string()],
            ).await?.ok_or_else(|| TalosError::internal("Missing fixture event"))?;
            record.event_seq = row.req_i64("event_seq", "fixture event")?;
        }
    }
    commit.active_turn = match commit.events.last() {
        Some(record) => {
            crate::session::agent_execution::record::load_active_turn(
                tx.as_mut(),
                &record.event.identity.session_id,
            )
            .await?
        }
        None => None,
    };
    tx.commit().await?;
    Ok(())
}
