use std::collections::HashMap;
use std::sync::{Arc, Weak};

use agent_protocol::AgentSessionContext;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessageBlockContent, AgentMessageRole, AgentUserContent,
};
use tokio::sync::{OwnedRwLockWriteGuard, RwLock};

use super::super::{conflict, database_error, decode, SqliteExecutionStore};
use super::{RecordRange, TalosError, TalosResult};

type SessionGate = RwLock<()>;
pub(in crate::execution) type SessionGates =
    Arc<std::sync::Mutex<HashMap<String, Weak<SessionGate>>>>;
pub(in crate::execution) type WriteLease = Arc<OwnedRwLockWriteGuard<()>>;

#[derive(sqlx::FromRow)]
struct SessionLogHead {
    kind: String,
    binding_json: Option<String>,
    generation: i64,
    log_end: i64,
    active_turn_id: Option<String>,
    retired: bool,
}

pub(in crate::execution) struct EventIndex<'a> {
    pub kind: Option<&'static str>,
    pub message_id: Option<&'a str>,
    pub role: Option<&'static str>,
    pub has_title_text: bool,
}

impl<'a> From<&'a AgentEvent> for EventIndex<'a> {
    fn from(event: &'a AgentEvent) -> Self {
        match &event.payload {
            AgentEventPayload::SteeringSubmitted(input) => Self {
                kind: Some("steeringSubmitted"),
                message_id: Some(&input.message_id),
                role: None,
                has_title_text: false,
            },
            AgentEventPayload::MessageStarted(start) => Self {
                kind: Some("messageStarted"),
                message_id: Some(&start.message.message_id),
                role: None,
                has_title_text: false,
            },
            AgentEventPayload::MessageCompleted(message) => Self {
                kind: Some("messageCompleted"),
                message_id: Some(&message.message_id),
                role: Some(match message.role {
                    AgentMessageRole::User => "user",
                    AgentMessageRole::Agent => "agent",
                    AgentMessageRole::System => "system",
                    AgentMessageRole::Tool => "tool",
                }),
                has_title_text: message.blocks.iter().any(|block| {
                    matches!(
                        block.content,
                        AgentMessageBlockContent::AssistantText(_)
                            | AgentMessageBlockContent::UserContent(AgentUserContent::Text { .. })
                    )
                }),
            },
            AgentEventPayload::MessageBlockCompleted(completed)
                if matches!(
                    completed.block.content,
                    AgentMessageBlockContent::ToolCall(_)
                ) =>
            {
                Self {
                    kind: Some("messageBlockCompleted"),
                    message_id: None,
                    role: None,
                    has_title_text: false,
                }
            }
            AgentEventPayload::MetricsUpdated(_) => Self {
                kind: Some("metricsUpdated"),
                message_id: None,
                role: None,
                has_title_text: false,
            },
            AgentEventPayload::TurnCompleted(_) => Self {
                kind: Some("turnCompleted"),
                message_id: None,
                role: None,
                has_title_text: false,
            },
            _ => Self {
                kind: None,
                message_id: None,
                role: None,
                has_title_text: false,
            },
        }
    }
}

impl SqliteExecutionStore {
    /// A cancelled caller detaches the blocking task, including during startup recovery.
    pub(in crate::execution) fn spawn_log_task<T: Send + 'static>(
        &self,
        run: impl FnOnce(super::TurnLog) -> T + Send + 'static,
    ) -> tokio::task::JoinHandle<T> {
        let log = self.turn_log.clone();
        let runtime_lease = self.runtime_lease.clone();
        tokio::task::spawn_blocking(move || {
            let _runtime_lease = runtime_lease;
            run(log)
        })
    }

    /// Once COMMIT is enqueued, SQLx can finish it after the caller is cancelled.
    /// Retain both namespace ownership and session gates until SQLite confirms the outcome.
    pub(in crate::execution) async fn commit_index(
        &self,
        tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        lease: impl Send + 'static,
    ) -> TalosResult<()> {
        self.commit_index_then(tx, lease, || {}).await
    }

    /// Publish local wakeups in the same detached task as the durable commit.
    pub(in crate::execution) async fn commit_index_then(
        &self,
        tx: sqlx::Transaction<'static, sqlx::Sqlite>,
        lease: impl Send + 'static,
        published: impl FnOnce() + Send + 'static,
    ) -> TalosResult<()> {
        let runtime_lease = self.runtime_lease.clone();
        tokio::spawn(async move {
            let _leases = (runtime_lease, lease);
            tx.commit().await.map_err(database_error)?;
            published();
            Ok(())
        })
        .await
        .map_err(|error| TalosError::internal_with_source("Publish execution Turn index.", error))?
    }

    /// Reconcile file tails. The caller must still hold the exclusive namespace lease,
    /// even when this store was originally opened by the initializer.
    pub async fn recover_turn_logs(&self) -> TalosResult<()> {
        if self.open_mode == crate::execution::OpenMode::SharedJoin {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "A shared runtime cannot recover namespace-wide Turn logs.",
            ));
        }
        self.reclaim_retired_logs().await?;
        let sessions: Vec<(String, i64, i64)> =
            sqlx::query_as("SELECT session_key,generation,log_end FROM sessions WHERE log_end > 0")
                .fetch_all(&self.pool)
                .await
                .map_err(database_error)?;
        self.spawn_log_task(move |log| log.recover(sessions))
            .await
            .map_err(|error| {
                TalosError::internal_with_source("Recover execution Turn logs.", error)
            })?
    }

    /// Finish a database-committed clear or retirement without advancing its generation.
    pub async fn reclaim_cleared_log(&self, session: &AgentSessionContext) -> TalosResult<()> {
        let lease = Arc::new(self.session_gate(&session.session_id)?.write_owned().await);
        let mut snapshot = self.pool.begin().await.map_err(database_error)?;
        Self::binding(&mut snapshot, session).await?;
        snapshot.commit().await.map_err(database_error)?;
        self.reclaim_session_log(&session.session_id, lease).await
    }

    async fn reclaim_retired_logs(&self) -> TalosResult<()> {
        loop {
            let sessions: Vec<String> = sqlx::query_scalar(
                "SELECT session_key FROM sessions WHERE retired_log_generation IS NOT NULL LIMIT 128",
            )
            .fetch_all(&self.pool)
            .await
            .map_err(database_error)?;
            if sessions.is_empty() {
                return Ok(());
            }
            for session in sessions {
                let lease = Arc::new(self.session_gate(&session)?.write_owned().await);
                self.reclaim_session_log(&session, lease).await?;
            }
        }
    }

    pub(in crate::execution) async fn reclaim_session_log(
        &self,
        session: &str,
        lease: WriteLease,
    ) -> TalosResult<()> {
        let generation: Option<i64> = sqlx::query_scalar(
            "SELECT retired_log_generation FROM sessions WHERE session_key=? AND retired_log_generation IS NOT NULL",
        )
        .bind(session)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let Some(generation) = generation else {
            return Ok(());
        };
        let id = session.to_owned();
        self.spawn_log_task(move |log| {
            let _lease = lease;
            log.remove(&id, generation as u64)
        })
        .await
        .map_err(|error| {
            TalosError::internal_with_source("Reclaim execution Turn log.", error)
        })??;
        sqlx::query(
            "UPDATE sessions SET retired_log_generation=NULL WHERE session_key=? AND retired_log_generation=?",
        )
        .bind(session)
        .bind(generation)
        .execute(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(())
    }

    pub(in crate::execution) async fn current_generation(&self, session: &str) -> TalosResult<u64> {
        let generation: Option<i64> = sqlx::query_scalar(
            "SELECT generation FROM sessions WHERE session_key = ? AND binding_json IS NOT NULL",
        )
        .bind(session)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        Ok(generation.unwrap_or_default() as u64)
    }

    pub(in crate::execution) async fn read_turn_event(
        &self,
        session: &str,
        generation: u64,
        range: RecordRange,
    ) -> TalosResult<AgentEvent> {
        self.read_turn_events(session, generation, vec![range])
            .await?
            .pop()
            .ok_or_else(|| TalosError::internal("Execution Turn log record is missing."))
    }

    pub(in crate::execution) fn session_gate(
        &self,
        session: &str,
    ) -> TalosResult<Arc<SessionGate>> {
        let mut gates = self
            .session_gates
            .lock()
            .map_err(|_| TalosError::internal("Execution Session lock is poisoned."))?;
        if let Some(gate) = gates.get(session).and_then(Weak::upgrade) {
            return Ok(gate);
        }
        gates.retain(|_, gate| gate.strong_count() != 0);
        let gate = Arc::new(SessionGate::new(()));
        gates.insert(session.to_owned(), Arc::downgrade(&gate));
        Ok(gate)
    }

    pub(in crate::execution) async fn stage_events(
        &self,
        session: &AgentSessionContext,
        events: &[AgentEvent],
        requires_active_turn: bool,
        inherited: Option<&agent_protocol::ForkContext>,
        lease: WriteLease,
    ) -> TalosResult<(u64, Vec<RecordRange>)> {
        let identity = &events.first().ok_or_else(conflict)?.identity;
        if identity.session_id != session.session_id {
            return Err(conflict());
        }
        let row: Option<SessionLogHead> = sqlx::query_as(
            "SELECT kind,binding_json,generation,log_end,active_turn_id,retired FROM sessions WHERE session_key=?",
        )
        .bind(&session.session_id)
        .fetch_optional(&self.pool)
        .await
        .map_err(database_error)?;
        let (generation, end, active) = if let Some(row) = row {
            if talos_types::SessionKind::parse(&row.kind)? != session.session_kind {
                return Err(TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "Execution Session binding does not match the authorized scope.",
                ));
            }
            if let Some(binding_json) = row.binding_json {
                if decode::<AgentSessionContext>(&binding_json)? != *session {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::PermissionDenied,
                        "Execution Session binding does not match the authorized scope.",
                    ));
                }
            }
            if row.retired {
                return Err(TalosError::new(
                    talos_error::ErrorCode::SessionNotFound,
                    "Execution Session was permanently deleted.",
                ));
            }
            (row.generation as u64, row.log_end, row.active_turn_id)
        } else {
            (0, 0, None)
        };
        if (requires_active_turn && active.is_none())
            || active
                .as_ref()
                .is_some_and(|turn| turn != &identity.turn_id)
        {
            return Err(conflict());
        }
        let mut records: Vec<_> = events
            .iter()
            .map(serde_json::to_vec)
            .collect::<Result<_, _>>()
            .map_err(|error| {
                TalosError::internal_with_source("Encode execution Turn record.", error)
            })?;
        if records
            .iter()
            .any(|record| record.len() > agent_protocol::MAX_EXECUTION_EVENT_BYTES)
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "Agent event exceeds the bounded execution event limit.",
            ));
        }
        if let Some(seed) = inherited {
            if end != 0 || generation != 0 || active.is_some() {
                return Err(conflict());
            }
            records.insert(0, super::inherited::encode_seed(seed)?);
        }
        let session = session.session_id.clone();
        let ranges = self
            .spawn_log_task(move |log| {
                let _lease = lease;
                log.append(&session, generation, end, &records)
            })
            .await
            .map_err(|error| {
                TalosError::internal_with_source("Stage execution Turn records.", error)
            })??;
        Ok((generation, ranges))
    }

    pub(in crate::execution) async fn read_turn_events(
        &self,
        session: &str,
        generation: u64,
        ranges: Vec<RecordRange>,
    ) -> TalosResult<Vec<AgentEvent>> {
        if ranges
            .iter()
            .any(|range| range.bytes > agent_protocol::MAX_EXECUTION_EVENT_BYTES as i64)
        {
            return Err(TalosError::internal(
                "Execution Turn event exceeds its record limit.",
            ));
        }
        let session = session.to_owned();
        self.spawn_log_task(move |log| log.read(&session, generation, &ranges))
            .await
            .map_err(|error| {
                TalosError::internal_with_source("Read execution Turn records.", error)
            })?
    }
}
