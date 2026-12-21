use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicBool, Ordering},
    Arc,
};
use talos_error::{TalosError, TalosResult};
use talos_storage::Storage;

use super::{AgentExecutionStore, SessionBinding, SessionQuery, SessionRecord, SessionTreeScope};
use crate::sqlite_helpers::{RowBuilder, StorageQueryExt, StorageTxQueryExt};

mod patch;
mod record;

#[async_trait]
pub trait SessionStore: Send + Sync {
    fn has_pending_handoffs(&self) -> bool;
    async fn ensure_handoff_available(&self, id: &str) -> TalosResult<()>;
    async fn deliver_handoffs(
        &self,
        owner: &str,
        node: &str,
        worker: &dyn agent_protocol::WorkerEnvironment,
    ) -> TalosResult<()>;

    async fn insert_session_record(&self, record: &SessionRecord) -> TalosResult<()>;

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

    async fn get_session_record(&self, session_id: &str) -> TalosResult<Option<SessionBinding>>;

    /// Identify a Personal Agent conversation from durable observations, including retired Agents.
    async fn is_personal_agent_conversation(&self, _record: &SessionRecord) -> TalosResult<bool> {
        Ok(false)
    }

    /// Product history generation, independent of Worker event projection.
    async fn get_history_generation(&self, _session_id: &str) -> TalosResult<Option<u64>> {
        Ok(None)
    }

    /// Original filesystem namespace, independently of the current business actor.
    /// A claimed Session may retain its original filesystem namespace.
    /// None means the namespace is the original SessionRecord.user_id.
    async fn get_workspace_user_id(&self, _session_id: &str) -> TalosResult<Option<String>> {
        Ok(None)
    }

    async fn list_session_records(&self, query: &SessionQuery) -> TalosResult<Vec<SessionBinding>>;

    async fn list_session_bindings(
        &self,
        query: &SessionQuery,
    ) -> TalosResult<Vec<(SessionBinding, String, u64)>>;

    async fn count_session_records(&self, query: &SessionQuery) -> TalosResult<usize>;

    async fn profile_counts(&self, user: &str, worker_only: bool) -> TalosResult<(u64, u64)>;

    /// Advance the generation and reset the delivery cursor after Worker Clear succeeds.
    async fn clear_session_history(&self, session_id: &str) -> TalosResult<bool>;

    async fn delete_session_record(&self, session_id: &str) -> TalosResult<bool>;

    /// Discards a just-created Session only while it has no durable work.
    async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool>;

    /// Deletes one Primary Session and every Session in its Agent tree.
    async fn delete_session_tree(&self, tree_root_session_id: &str) -> TalosResult<bool>;
}

pub struct DatabaseSessionStore {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) journal: tokio::sync::OnceCell<crate::test_support::Journal>,
    has_handoffs: AtomicBool,
    pub(crate) storage: Arc<dyn Storage>,
}

impl DatabaseSessionStore {
    fn session_row(
        record: &SessionRecord,
        workspace_owner: &str,
        fork_cutoff: i64,
    ) -> TalosResult<RowBuilder> {
        let mut row = RowBuilder::new();
        row.str("execution_architecture", "worker")
            .str("session_key", &record.id)
            .str("session_kind", record.session_kind.as_str())
            .str("user_id", &record.user_id)
            .str("source_type", record.source_type.as_str())
            .str("source_provider", record.source_provider.as_str())
            .str("agent_id", &record.agent_id)
            .str("execution_node_id", &record.execution_node_id)
            .opt_str("tree_root_session_id", record.tree_root_session_id.clone())
            .num("created_at", record.created_at)
            .str("workspace_id", &record.workspace_id)
            .opt_str("project_id", record.project_id.clone());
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
        let has_handoffs = storage
            .exists(
                "SELECT 1 FROM sqlite_master WHERE name='pending_handoffs'",
                &[],
            )
            .await?;
        Ok(Self {
            storage,
            #[cfg(any(test, feature = "test-support"))]
            journal: Default::default(),
            has_handoffs: AtomicBool::new(has_handoffs),
        })
    }

    /// Creates an isolated migrated SQLite `:memory:` Session repository for tests.
    pub async fn in_memory() -> TalosResult<Self> {
        let storage = crate::sqlite_helpers::in_memory_sqlite().await?;
        Self::new(Arc::new(storage)).await
    }
}

#[async_trait]
impl SessionStore for DatabaseSessionStore {
    async fn ensure_handoff_available(&self, id: &str) -> TalosResult<()> {
        if self.has_pending_handoffs() {
            crate::handoff::ensure_available(self.storage.as_ref(), id).await?;
        }
        Ok(())
    }
    fn has_pending_handoffs(&self) -> bool {
        self.has_handoffs.load(Ordering::Relaxed)
    }
    async fn deliver_handoffs(
        &self,
        owner: &str,
        node: &str,
        worker: &dyn agent_protocol::WorkerEnvironment,
    ) -> TalosResult<()> {
        if self.has_pending_handoffs()
            && !crate::handoff::deliver(self.storage.as_ref(), owner, node, |batch| {
                worker.import_handoff(
                    agent_protocol::WorkerEnvironmentContext {
                        user_id: owner.into(),
                        username: None,
                        workspace_id: None,
                    },
                    batch,
                )
            })
            .await?
        {
            self.has_handoffs.store(false, Ordering::Relaxed);
        }
        Ok(())
    }

    async fn is_personal_agent_conversation(&self, record: &SessionRecord) -> TalosResult<bool> {
        self.storage
            .exists(
                "SELECT 1 FROM agent_bindings WHERE node_id=? AND agent_id=? AND conversation_session_id=? LIMIT 1",
                &[&record.execution_node_id, &record.agent_id, &record.id],
            )
            .await
    }

    async fn get_history_generation(&self, session_id: &str) -> TalosResult<Option<u64>> {
        self.ensure_handoff_available(session_id).await?;
        AgentExecutionStore::history_generation(self, session_id).await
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

    async fn ensure_worker_execution_session(&self, session_id: &str) -> TalosResult<()> {
        self.ensure_handoff_available(session_id).await?;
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
             AND tree_root_session_id IS NULL",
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
            if child.tree_root_session_id.as_deref() != Some(root.id.as_str())
                || child.id == root.id
                || child.user_id != root.user_id
                || child.execution_node_id != root.execution_node_id
                || child.workspace_id != root.workspace_id
                || child.project_id != root.project_id
            {
                return Err(TalosError::authorization_denied());
            }
            if let Some(existing) = saved.get(&child.id) {
                if existing.tree_root_session_id != child.tree_root_session_id
                    || existing.agent_id != child.agent_id
                    || existing.user_id != root.user_id
                    || existing.execution_node_id != root.execution_node_id
                    || existing.workspace_id != root.workspace_id
                    || existing.project_id != root.project_id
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

    async fn get_session_record(&self, session_id: &str) -> TalosResult<Option<SessionBinding>> {
        self.ensure_handoff_available(session_id).await?;
        let row = self.fetch_session_row(session_id).await?;
        row.as_ref().map(Self::parse_session_record).transpose()
    }

    async fn list_session_records(&self, query: &SessionQuery) -> TalosResult<Vec<SessionBinding>> {
        Ok(self
            .list_session_bindings(query)
            .await?
            .into_iter()
            .map(|(record, _, _)| record)
            .collect())
    }

    async fn list_session_bindings(
        &self,
        query: &SessionQuery,
    ) -> TalosResult<Vec<(SessionBinding, String, u64)>> {
        let mut sql = format!("SELECT {},COALESCE(workspace_user_id,user_id) AS namespace,history_generation FROM sessions", record::SESSION_COLUMNS);
        let mut params = Vec::new();
        append_session_filters(query, &mut sql, &mut params);
        if query.limit.is_some() || query.offset.is_some() || query.after.is_some() {
            sql.push_str(" ORDER BY created_at DESC, session_key ASC");
        }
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
            records.push((
                record,
                row.get_string("namespace").unwrap_or_default(),
                crate::sqlite_helpers::non_negative_i64_as(&row, "history_generation"),
            ));
        }
        Ok(records)
    }

    async fn profile_counts(&self, user: &str, worker_only: bool) -> TalosResult<(u64, u64)> {
        use crate::sqlite_helpers::StorageRowExt;
        let mut sql = String::from(
            "SELECT COUNT(*) AS total, COALESCE(SUM((
                SELECT SUM(messages) FROM profile_message_usage WHERE session_id=sessions.session_key
             )),0) AS messages FROM sessions",
        );
        let mut params = Vec::new();
        append_session_filters(
            &SessionQuery {
                user_id: Some(user.into()),
                worker_execution_only: worker_only,
                tree_scope: SessionTreeScope::Primary,
                ..Default::default()
            },
            &mut sql,
            &mut params,
        );
        let row = self
            .storage
            .query_opt(&sql, &params.iter().map(String::as_str).collect::<Vec<_>>())
            .await?
            .ok_or_else(|| TalosError::internal("Missing Profile counts."))?;
        Ok((
            row.req_u64("total", "Invalid Session total.")?,
            row.req_u64("messages", "Invalid message total.")?,
        ))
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

    async fn clear_session_history(&self, session_id: &str) -> TalosResult<bool> {
        self.clear_session_history_record(session_id).await
    }

    async fn delete_session_record(&self, session_id: &str) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        super::delivery::ensure_settled(&mut *transaction, &[session_id]).await?;
        let affected = transaction
            .execute("DELETE FROM sessions WHERE session_key = ?", &[session_id])
            .await?;
        transaction.commit().await?;
        Ok(affected > 0)
    }

    async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        let query = "DELETE FROM sessions WHERE session_key = ?1
            AND delivered_offset = 0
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
        super::delivery::ensure_settled(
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
    // Explicit tree cleanup must still fence and settle every retired child.
    if !matches!(query.tree_scope, SessionTreeScope::SubagentTree { .. }) {
        clauses.push("NOT EXISTS (SELECT 1 FROM computer_deletions d WHERE d.node_id=sessions.execution_node_id AND d.owner_user_id=sessions.user_id)");
    }
    match &query.tree_scope {
        SessionTreeScope::Primary => clauses.push("tree_root_session_id IS NULL"),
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
        ("project_id = ?", &query.project_id),
    ] {
        if let Some(value) = value.as_deref() {
            clauses.push(clause);
            params.push(value.to_string());
        }
    }
    if let Some(after) = &query.after {
        clauses.push("created_at <= ? AND (created_at < ? OR session_key > ?)");
        params.push(after.timestamp.to_string());
        params.push(after.timestamp.to_string());
        params.push(after.session_id.clone());
    }
    if !clauses.is_empty() {
        sql.push_str(" WHERE ");
        sql.push_str(&clauses.join(" AND "));
    }
}
