use async_trait::async_trait;
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
use talos_storage::Storage;
use talos_types::{ContextUsage, DEFAULT_SESSION_TITLE};

use super::{
    AccumulateSessionUsageParams, AgentExecutionStore, PatchSessionParams, SessionQuery,
    SessionRecord, SessionSummary, SessionTreeIdentity, SessionTreeScope,
};
use crate::sqlite_helpers::{
    encode_json, RowBuilder, StorageQueryExt, StorageRowExt, StorageTxQueryExt,
};

mod dream;
mod patch;
mod record;

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn insert_session_record(&self, record: &SessionRecord) -> TalosResult<()>;

    async fn child_tree_imported(&self, root: &SessionRecord) -> TalosResult<bool>;
    async fn acknowledge_child_tree(&self, root: &SessionRecord) -> TalosResult<()>;

    async fn project_child_sessions(
        &self,
        root: &SessionRecord,
        workspace_owner: &str,
        children: &[SessionRecord],
    ) -> TalosResult<()>;

    async fn insert_session_with_fork_boundary(
        &self,
        record: &SessionRecord,
        workspace_owner: &str,
        fork_cutoff: i64,
    ) -> TalosResult<()> {
        if workspace_owner != record.user_id || fork_cutoff != 0 {
            return Err(TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "The Session Store cannot publish Fork history.",
            ));
        }
        self.insert_session_record(record).await
    }

    /// Rejects legacy or imported history before any execution, wakeup, or memory work.
    /// New products create a fresh Session rather than adopting old execution state.
    async fn ensure_worker_execution_session(&self, session_id: &str) -> TalosResult<()>;

    async fn get_session_record(&self, session_id: &str) -> TalosResult<Option<SessionRecord>>;

    /// Identify a Personal Agent conversation from durable observations, including retired Agents.
    async fn is_personal_agent_conversation(&self, _record: &SessionRecord) -> TalosResult<bool> {
        Ok(false)
    }

    /// Product consumption position for retained Worker Dream execution facts.
    async fn dream_memory_cursor(
        &self,
        _session_id: &str,
    ) -> TalosResult<Option<agent_protocol::DreamMemoryCursor>> {
        Err(TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Dream Memory consumption is unavailable.",
        ))
    }

    /// Qualify maintenance from already committed product source mappings before waking.
    async fn has_pending_dream_memory(&self, _session_id: &str) -> TalosResult<bool> {
        Err(TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Dream Memory eligibility is unavailable.",
        ))
    }

    /// Advance only after idempotent Profile settlement has succeeded.
    async fn advance_dream_memory_cursor(
        &self,
        _session_id: &str,
        _expected: Option<&agent_protocol::DreamMemoryCursor>,
        _next: &agent_protocol::DreamMemoryCursor,
        _covers_until_seq: Option<u64>,
    ) -> TalosResult<()> {
        Err(TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Dream Memory consumption is unavailable.",
        ))
    }

    /// Canonical completed Agent sequence; no source DB cursor or execution claim.
    async fn get_history_cursor(
        &self,
        _session_id: &str,
    ) -> TalosResult<Option<talos_types::SessionHistoryCursor>> {
        Ok(None)
    }

    /// Original filesystem namespace, independently of the current business actor.
    /// A claimed Session may retain its original filesystem namespace.
    /// None means the namespace is the original SessionRecord.user_id.
    async fn get_workspace_user_id(&self, _session_id: &str) -> TalosResult<Option<String>> {
        Ok(None)
    }

    /// Sets an untitled Session's generated title only while the originating Turn still owns it.
    async fn set_generated_title(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
        title: &str,
    ) -> TalosResult<bool>;

    async fn list_session_records(&self, query: &SessionQuery) -> TalosResult<Vec<SessionRecord>>;

    /// Batch display activity for already authorized Session IDs, without replaying history.
    async fn active_session_ids(
        &self,
        session_ids: &[String],
    ) -> TalosResult<std::collections::BTreeSet<String>>;

    async fn count_session_records(&self, query: &SessionQuery) -> TalosResult<usize>;

    /// Returns current Session and Message counts for one owner.
    async fn summarize_sessions(&self, user_id: &str) -> TalosResult<SessionSummary>;

    /// Returns whether one Session tree contains a non-terminal child Turn.
    async fn has_active_subagent_turn(&self, tree_root_session_id: &str) -> TalosResult<bool>;

    /// Returns whether any Session currently owns a non-terminal Agent Turn.
    async fn has_nonterminal_turns(&self, node_id: Option<&str>) -> TalosResult<bool>;

    /// Atomically rejects active Sessions and applies the specified record change.
    async fn patch_session(&self, params: PatchSessionParams)
        -> TalosResult<Option<SessionRecord>>;

    /// Atomically accumulates one token delta without replacing other Session summaries.
    async fn accumulate_session_usage(
        &self,
        params: AccumulateSessionUsageParams,
    ) -> TalosResult<Option<SessionRecord>>;

    /// Atomically removes canonical conversation facts and resets one idle Session summary.
    async fn clear_session_history(&self, session_id: &str, cleared_at: u64) -> TalosResult<bool>;

    /// Atomically replaces the latest context snapshot without overwriting other Session fields.
    async fn update_context_usage(
        &self,
        session_id: &str,
        context_usage: &ContextUsage,
    ) -> TalosResult<bool>;

    /// Advances the contiguous session range already processed into long-term memory.
    async fn advance_memory_processed_until_event_seq(
        &self,
        session_id: &str,
        expected_until_seq: u64,
        next_until_seq: u64,
    ) -> TalosResult<()>;

    async fn delete_session_record(&self, session_id: &str) -> TalosResult<bool>;

    /// Discards a just-created Session only while it has no durable work.
    async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool>;

    /// Deletes one Primary Session and every Session in its Agent tree.
    async fn delete_session_tree(&self, tree_root_session_id: &str) -> TalosResult<bool>;
}

pub struct DatabaseSessionStore {
    pub(crate) storage: Arc<dyn Storage>,
}

impl DatabaseSessionStore {
    fn session_row(
        record: &SessionRecord,
        workspace_owner: &str,
        fork_cutoff: i64,
    ) -> TalosResult<RowBuilder> {
        let (parent_session_id, parent_turn_id, tree_root_session_id, agent_path) =
            match &record.tree_identity {
                SessionTreeIdentity::Primary => (None, None, None, None),
                SessionTreeIdentity::Subagent {
                    parent,
                    tree_root_session_id,
                    path,
                } => (
                    Some(parent.session_id.clone()),
                    Some(parent.turn_id.clone()),
                    Some(tree_root_session_id.clone()),
                    Some(path.to_string()),
                ),
            };
        let mut row = RowBuilder::new();
        row.str("execution_architecture", "worker")
            .str("session_key", &record.id)
            .str("session_kind", record.session_kind.as_str())
            .str("user_id", &record.user_id)
            .str("source_type", record.source_type.as_str())
            .str("source_provider", record.source_provider.as_str())
            .opt_str("channel_id", record.channel_id.clone())
            .str("agent_id", &record.agent_id)
            .str("execution_node_id", &record.execution_node_id)
            .opt_str("parent_session_id", parent_session_id)
            .opt_str("parent_turn_id", parent_turn_id)
            .opt_str("tree_root_session_id", tree_root_session_id)
            .opt_str("agent_path", agent_path)
            .opt_str("thread_id", record.thread_id.clone())
            .str(
                "environment_json",
                encode_json(&record.environment, "session state")?,
            )
            .num("created_at", record.created_at)
            .num("last_activity", record.last_activity)
            .str("title", &record.title)
            .num("message_count", record.message_count)
            .num("latest_turn_seq", record.latest_turn_seq)
            .num(
                "memory_processed_until_event_seq",
                record.memory_processed_until_event_seq,
            )
            .str("usage_json", encode_json(&record.usage, "session state")?)
            .str("conf_json", encode_json(&record.conf, "session state")?)
            .str("workspace_id", &record.workspace_id)
            .opt_str("project_id", record.project_id.clone())
            .opt_str(
                "current_directory",
                record
                    .current_directory
                    .as_ref()
                    .map(|path| path.display().to_string()),
            )
            .num("pinned", i64::from(record.pinned));
        if workspace_owner != record.user_id {
            row.str("workspace_user_id", workspace_owner);
        }
        if fork_cutoff != 0 {
            row.num("fork_copied_through", fork_cutoff);
        }
        Ok(row)
    }

    /// Constructs automation persistence on the exact original transaction owner.
    pub fn automation_store(&self) -> crate::automation::goal_loop::DatabaseAutomationStore {
        crate::automation::goal_loop::DatabaseAutomationStore::new(self.storage.clone())
    }

    pub async fn new(storage: Arc<dyn Storage>) -> TalosResult<Self> {
        Ok(Self { storage })
    }

    /// Creates an isolated migrated SQLite `:memory:` Session repository for tests.
    pub async fn in_memory() -> TalosResult<Self> {
        let storage = crate::sqlite_helpers::in_memory_sqlite().await?;
        Self::new(Arc::new(storage)).await
    }
}

#[async_trait]
impl SessionStore for DatabaseSessionStore {
    async fn is_personal_agent_conversation(&self, record: &SessionRecord) -> TalosResult<bool> {
        self.storage
            .exists(
                "SELECT 1 FROM agent_definition_observations WHERE node_id=? AND agent_id=? AND conversation_session_id=? LIMIT 1",
                &[&record.execution_node_id, &record.agent_id, &record.id],
            )
            .await
    }

    async fn dream_memory_cursor(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<agent_protocol::DreamMemoryCursor>> {
        dream::read_cursor(self, session_id).await
    }

    async fn has_pending_dream_memory(&self, session_id: &str) -> TalosResult<bool> {
        dream::has_pending(self, session_id).await
    }

    async fn advance_dream_memory_cursor(
        &self,
        session_id: &str,
        expected: Option<&agent_protocol::DreamMemoryCursor>,
        next: &agent_protocol::DreamMemoryCursor,
        covers_until_seq: Option<u64>,
    ) -> TalosResult<()> {
        dream::advance_cursor(self, session_id, expected, next, covers_until_seq).await
    }

    async fn get_history_cursor(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<talos_types::SessionHistoryCursor>> {
        let mut tx = self.storage.begin_read_transaction().await?;
        let rows = tx
            .query(
                "SELECT history_generation FROM sessions WHERE session_key = ?",
                &[session_id],
            )
            .await?;
        let Some(row) = rows.first() else {
            tx.commit().await?;
            return Ok(None);
        };
        let generation = row
            .get_i64("history_generation")
            .ok_or_else(|| TalosError::internal("Session history generation is unavailable."))?;
        let rows = tx.query("SELECT turn_id, sequence FROM committed_agent_events WHERE session_id = ? AND history_generation = ? AND json_extract(payload_json, '$.type') IN ('turnCompleted', 'turnFailed') ORDER BY event_seq DESC LIMIT 1", &[session_id, &generation.to_string()]).await?;
        let history_cursor = talos_types::SessionHistoryCursor {
            history_generation: generation as u64,
            completed_turn_id: rows.first().and_then(|r| r.get_string("turn_id")),
            completed_event_sequence: rows
                .first()
                .and_then(|r| r.get_i64("sequence"))
                .unwrap_or(0) as u64,
        };
        tx.commit().await?;
        Ok(Some(history_cursor))
    }

    async fn get_workspace_user_id(&self, session_id: &str) -> TalosResult<Option<String>> {
        Ok(self
            .storage
            .query(
                "SELECT workspace_user_id AS namespace FROM sessions WHERE session_key = ?",
                &[session_id],
            )
            .await?
            .first()
            .and_then(|r| r.get_string("namespace")))
    }

    async fn set_generated_title(
        &self,
        identity: &talos_agent_api::AgentTurnRef,
        title: &str,
    ) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        let affected = transaction.execute(
            "UPDATE sessions SET title = ? WHERE session_key = ? AND title = ? AND EXISTS (SELECT 1 FROM visible_agent_events WHERE session_id = ? AND turn_id = ? AND sequence IS NOT NULL AND json_extract(payload_json, '$.type') = 'turnCompleted')",
            &[title, &identity.session_id, DEFAULT_SESSION_TITLE, &identity.session_id, &identity.turn_id],
        ).await?;
        transaction.commit().await?;
        Ok(affected > 0)
    }

    async fn ensure_worker_execution_session(&self, session_id: &str) -> TalosResult<()> {
        let rows = self
            .storage
            .query(
                "SELECT execution_architecture FROM sessions WHERE session_key = ?",
                &[session_id],
            )
            .await?;
        match rows
            .first()
            .and_then(|row| row.get_string("execution_architecture"))
            .as_deref()
        {
            Some("worker") => Ok(()),
            Some("legacy_read_only" | "replica_read_only") => Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "This Session is read-only history. Create a new Session to run an Agent.",
            )),
            None => Err(TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "Session not found.",
            )),
            Some(_) => Err(TalosError::internal(
                "Session has an invalid execution architecture.",
            )),
        }
    }

    async fn insert_session_record(&self, record: &SessionRecord) -> TalosResult<()> {
        self.insert_session_with_fork_boundary(record, &record.user_id, 0)
            .await
    }

    async fn insert_session_with_fork_boundary(
        &self,
        record: &SessionRecord,
        workspace_owner: &str,
        fork_cutoff: i64,
    ) -> TalosResult<()> {
        let row = Self::session_row(record, workspace_owner, fork_cutoff)?;
        let (sql, params) = row.build_insert("sessions", " ON CONFLICT(session_key) DO NOTHING");
        let mut transaction = self.storage.begin_transaction().await?;
        if let Some(id) = record.project_id.as_deref() {
            if !transaction.exists("SELECT 1 FROM projects WHERE project_id=? AND user_id=? AND execution_node_id=? AND state='active'", &[id,&record.user_id,&record.execution_node_id]).await? {
                transaction.rollback().await?;
                return Err(TalosError::new(talos_error::ErrorCode::ResourceNotFound,"Project binding unavailable."));
            }
        }
        let inserted = transaction.execute(&sql, &params).await?;
        if inserted == 0 {
            return Err(TalosError::new(
                talos_error::ErrorCode::AlreadyExists,
                "The Session already exists.",
            ));
        }
        transaction.commit().await
    }

    async fn child_tree_imported(&self, root: &SessionRecord) -> TalosResult<bool> {
        self.storage.exists("SELECT 1 FROM sessions WHERE session_key=? AND user_id=? AND execution_node_id=? AND workspace_id=? AND child_tree_imported=1", &[&root.id,&root.user_id,&root.execution_node_id,&root.workspace_id]).await
    }
    async fn acknowledge_child_tree(&self, root: &SessionRecord) -> TalosResult<()> {
        self.storage.execute("UPDATE sessions SET child_tree_imported=1 WHERE session_key=? AND user_id=? AND execution_node_id=? AND workspace_id=?", &[&root.id,&root.user_id,&root.execution_node_id,&root.workspace_id]).await?;
        Ok(())
    }
    async fn project_child_sessions(
        &self,
        root: &SessionRecord,
        workspace_owner: &str,
        children: &[SessionRecord],
    ) -> TalosResult<()> {
        if children.is_empty() {
            return Ok(());
        }
        let mut tx = self.storage.begin_transaction().await?;
        // Never publish a late page after the authorized root was deleted.
        let bound = tx
            .query(
                "SELECT 1 FROM sessions WHERE session_key=? AND user_id=? AND execution_node_id=?
             AND workspace_id=? AND COALESCE(workspace_user_id, user_id)=?
             AND NULLIF(parent_session_id, '') IS NULL",
                &[
                    &root.id,
                    &root.user_id,
                    &root.execution_node_id,
                    &root.workspace_id,
                    workspace_owner,
                ],
            )
            .await?;
        if bound.is_empty() {
            return Err(TalosError::authorization_denied());
        }
        let keys = children
            .iter()
            .map(|row| row.id.as_str())
            .collect::<Vec<_>>();
        let placeholders = vec!["?"; keys.len()].join(",");
        let sql = format!(
            "SELECT {} FROM sessions WHERE session_key IN ({placeholders})",
            record::SESSION_COLUMNS
        );
        let mut saved = std::collections::HashMap::new();
        for row in tx.query(&sql, &keys).await? {
            let existing = Self::parse_session_record(&row)?;
            saved.insert(existing.id.clone(), existing);
        }
        for child in children {
            if !matches!(&child.tree_identity, SessionTreeIdentity::Subagent { tree_root_session_id, parent, .. }
                if tree_root_session_id == &root.id && parent.session_id != child.id)
                || child.user_id != root.user_id
                || child.execution_node_id != root.execution_node_id
                || child.workspace_id != root.workspace_id
            {
                return Err(TalosError::authorization_denied());
            }
            if let Some(existing) = saved.get(&child.id) {
                if existing.tree_identity != child.tree_identity
                    || existing.user_id != root.user_id
                    || existing.execution_node_id != root.execution_node_id
                    || existing.workspace_id != root.workspace_id
                {
                    return Err(TalosError::authorization_denied());
                }
                continue;
            }
            let row = Self::session_row(child, workspace_owner, 0)?;
            let (sql, params) = row.build_insert("sessions", "");
            tx.execute(&sql, &params).await?;
        }
        tx.commit().await
    }

    async fn get_session_record(&self, session_id: &str) -> TalosResult<Option<SessionRecord>> {
        let row = self.fetch_session_row(session_id).await?;
        row.as_ref().map(Self::parse_session_record).transpose()
    }

    async fn list_session_records(&self, query: &SessionQuery) -> TalosResult<Vec<SessionRecord>> {
        let mut sql = format!("SELECT {} FROM sessions", record::SESSION_COLUMNS);
        let mut params = Vec::new();
        append_session_filters(query, &mut sql, &mut params);
        sql.push_str(" ORDER BY last_activity DESC, session_key ASC");
        if let Some(limit) = query.limit {
            sql.push_str(" LIMIT ?");
            params.push(limit.to_string());
        } else if query.offset.is_some() {
            sql.push_str(" LIMIT -1");
        }
        if let Some(offset) = query.offset {
            sql.push_str(" OFFSET ?");
            params.push(offset.to_string());
        }

        let params_ref = params.iter().map(String::as_str).collect::<Vec<_>>();
        let rows = self.storage.query(&sql, &params_ref).await?;
        let mut records = Vec::new();
        for row in rows {
            let record = Self::parse_session_record(&row)?;
            if query
                .provider
                .as_ref()
                .is_some_and(|value| record.source_provider.as_str() != value)
            {
                continue;
            }
            records.push(record);
        }
        Ok(records)
    }

    async fn active_session_ids(
        &self,
        session_ids: &[String],
    ) -> TalosResult<std::collections::BTreeSet<String>> {
        self.read_active_session_ids(session_ids).await
    }

    async fn count_session_records(&self, query: &SessionQuery) -> TalosResult<usize> {
        if query.provider.is_some() {
            let mut count_query = query.clone();
            count_query.limit = None;
            count_query.offset = None;
            return Ok(self.list_session_records(&count_query).await?.len());
        }

        let mut sql = "SELECT COUNT(*) as total FROM sessions".to_string();
        let mut params = Vec::new();
        append_session_filters(query, &mut sql, &mut params);

        let params_ref = params.iter().map(String::as_str).collect::<Vec<_>>();
        Ok(self
            .storage
            .query_opt(&sql, &params_ref)
            .await?
            .and_then(|row| row.get_i64("total"))
            .unwrap_or_default()
            .max(0) as usize)
    }

    async fn summarize_sessions(&self, user_id: &str) -> TalosResult<SessionSummary> {
        let row = self
            .storage
            .query_opt(
                "SELECT COUNT(*) AS session_count, COALESCE(SUM(message_count), 0) AS message_count FROM sessions WHERE user_id = ? AND NULLIF(parent_session_id, '') IS NULL",
                &[user_id],
            )
            .await?
            .ok_or_else(|| TalosError::internal("summarize sessions returned no aggregate row"))?;
        Ok(SessionSummary {
            session_count: row.req_u64(
                "session_count",
                "summarize sessions returned an invalid session count",
            )?,
            message_count: row.req_u64(
                "message_count",
                "summarize sessions returned an invalid message count",
            )?,
        })
    }

    async fn has_active_subagent_turn(&self, tree_root_session_id: &str) -> TalosResult<bool> {
        self.storage
            .exists(
                "SELECT 1 AS active FROM sessions AS child INNER JOIN agent_active_turns AS turn ON turn.session_id = child.session_key WHERE child.tree_root_session_id = ? LIMIT 1",
                &[tree_root_session_id],
            )
            .await
    }

    async fn has_nonterminal_turns(&self, node_id: Option<&str>) -> TalosResult<bool> {
        match node_id {
            Some(node_id) => self.storage.exists(
                "SELECT 1 AS active FROM agent_active_turns a JOIN sessions s ON s.session_key = a.session_id WHERE s.execution_node_id = ? LIMIT 1", &[node_id],
            ).await,
            None => self.storage.exists("SELECT 1 AS active FROM agent_active_turns LIMIT 1", &[]).await,
        }
    }

    async fn patch_session(
        &self,
        params: PatchSessionParams,
    ) -> TalosResult<Option<SessionRecord>> {
        self.patch_session_record(params).await
    }

    async fn accumulate_session_usage(
        &self,
        params: AccumulateSessionUsageParams,
    ) -> TalosResult<Option<SessionRecord>> {
        let mut transaction = self.storage.begin_transaction().await?;
        let Some(mut record) =
            Self::fetch_session_in_transaction(transaction.as_mut(), params.session_id.as_str())
                .await?
        else {
            transaction.rollback().await?;
            return Ok(None);
        };
        record.usage.tokens.accumulate(&params.tokens);
        record.last_activity = params.last_activity;
        let usage_json = encode_json(&record.usage, "session state")?;
        let last_activity = params.last_activity.to_string();
        transaction
            .execute(
                "UPDATE sessions SET usage_json = ?, last_activity = ? WHERE session_key = ?",
                &[
                    usage_json.as_str(),
                    last_activity.as_str(),
                    params.session_id.as_str(),
                ],
            )
            .await?;
        transaction.commit().await?;
        Ok(Some(record))
    }

    async fn clear_session_history(&self, session_id: &str, cleared_at: u64) -> TalosResult<bool> {
        self.clear_session_history_record(session_id, cleared_at)
            .await
    }

    async fn update_context_usage(
        &self,
        session_id: &str,
        context_usage: &ContextUsage,
    ) -> TalosResult<bool> {
        let context_usage_json = encode_json(context_usage, "session state")?;
        let mut transaction = self.storage.begin_transaction().await?;
        let affected = transaction
            .execute(
                "UPDATE sessions SET usage_json = json_set(usage_json, '$.context', json(?)) WHERE session_key = ?",
                &[context_usage_json.as_str(), session_id],
            )
            .await?;
        transaction.commit().await?;
        Ok(affected > 0)
    }

    async fn advance_memory_processed_until_event_seq(
        &self,
        session_id: &str,
        expected_until_seq: u64,
        next_until_seq: u64,
    ) -> TalosResult<()> {
        if next_until_seq < expected_until_seq {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "memory cursor cannot move backwards".to_string(),
            ));
        }
        if next_until_seq > expected_until_seq {
            let next_event_seq = i64::try_from(next_until_seq).map_err(|_| {
                TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "memory cursor exceeds canonical event sequence range",
                )
            })?;
            let source = AgentExecutionStore::get_agent_event(self, next_event_seq)
                .await?
                .ok_or_else(|| {
                    TalosError::new(
                        talos_error::ErrorCode::InvalidRequest,
                        "memory cursor source event does not exist",
                    )
                })?;
            if source.event.identity.session_id != session_id || !source.event.payload.is_terminal()
            {
                return Err(TalosError::new(
                    talos_error::ErrorCode::InvalidRequest,
                    "memory cursor must reference a terminal event from the same Session",
                ));
            }
        }
        let mut transaction = self.storage.begin_transaction().await?;
        let affected = transaction.execute("UPDATE sessions SET memory_processed_until_event_seq = ? WHERE session_key = ? AND memory_processed_until_event_seq = ?", &[&next_until_seq.to_string(), session_id, &expected_until_seq.to_string()]).await?;
        transaction.commit().await?;
        if affected > 0 {
            return Ok(());
        }
        let current = self
            .get_session_record(session_id)
            .await?
            .ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    session_id.to_string(),
                )
            })?
            .memory_processed_until_event_seq;
        if current >= next_until_seq {
            return Ok(());
        }
        Err(TalosError::new(talos_error::ErrorCode::Conflict, format!(
            "memory cursor conflict for session '{session_id}': expected {expected_until_seq}, current {current}"
        )))
    }

    async fn delete_session_record(&self, session_id: &str) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        super::worker_projection::ensure_settled(&mut *transaction, &[session_id]).await?;
        let affected = transaction
            .execute("DELETE FROM sessions WHERE session_key = ?", &[session_id])
            .await?;
        transaction.commit().await?;
        Ok(affected > 0)
    }

    async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        let query = "DELETE FROM sessions WHERE session_key = ?1
            AND NOT EXISTS (SELECT 1 FROM visible_agent_events WHERE session_id = ?1)
            AND NOT EXISTS (SELECT 1 FROM sessions AS child
                            WHERE child.tree_root_session_id = ?1 AND child.session_key <> ?1)";
        let affected = transaction.execute(query, &[session_id]).await?;
        transaction.commit().await?;
        Ok(affected > 0)
    }

    async fn delete_session_tree(&self, tree_root_session_id: &str) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        let rows = transaction.query("SELECT session_key FROM sessions WHERE session_key = ? OR tree_root_session_id = ?", &[tree_root_session_id, tree_root_session_id]).await?;
        let session_ids: Vec<_> = rows
            .iter()
            .map(|row| row.get_string("session_key").expect("persisted Session ID"))
            .collect();
        super::worker_projection::ensure_settled(
            &mut *transaction,
            &session_ids.iter().map(String::as_str).collect::<Vec<_>>(),
        )
        .await?;
        let affected = transaction
            .execute(
                "DELETE FROM sessions WHERE session_key = ? OR tree_root_session_id = ?",
                &[tree_root_session_id, tree_root_session_id],
            )
            .await?;
        transaction.commit().await?;
        Ok(affected > 0)
    }
}

fn append_session_filters(query: &SessionQuery, sql: &mut String, params: &mut Vec<String>) {
    let mut clauses = Vec::new();
    match &query.tree_scope {
        SessionTreeScope::Primary => clauses.push("NULLIF(parent_session_id, '') IS NULL"),
        SessionTreeScope::SubagentTree {
            tree_root_session_id,
        } => {
            clauses.push("tree_root_session_id = ?");
            params.push(tree_root_session_id.clone());
        }
        SessionTreeScope::All => {}
    }
    if query.worker_execution_only {
        clauses.push("execution_architecture = 'worker'");
    }
    for (clause, value) in [
        ("agent_id = ?", &query.agent_id),
        ("execution_node_id = ?", &query.execution_node_id),
        ("user_id = ?", &query.user_id),
        ("channel_id = ?", &query.channel_id),
        ("project_id = ?", &query.project_id),
    ] {
        if let Some(value) = value.as_deref() {
            clauses.push(clause);
            params.push(value.to_string());
        }
    }
    if query.memory_pending_only {
        clauses.push(
            "EXISTS (SELECT 1 FROM visible_agent_events AS event WHERE event.session_id = sessions.session_key AND json_extract(event.payload_json, '$.type') IN ('turnCompleted', 'turnFailed') AND event.event_seq > sessions.memory_processed_until_event_seq)",
        );
    }
    if let Some(after) = &query.after {
        clauses.push("(last_activity < ? OR (last_activity = ? AND session_key > ?))");
        params.push(after.last_activity.to_string());
        params.push(after.last_activity.to_string());
        params.push(after.session_id.clone());
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
}
