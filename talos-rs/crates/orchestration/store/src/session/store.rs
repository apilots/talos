use async_trait::async_trait;
use std::sync::Arc;
use talos_error::{TalosError, TalosResult};
use talos_storage::{Storage, StorageTransaction};

use super::{SessionBinding, SessionQuery, SessionRecord};
use crate::sqlite_helpers::{RowBuilder, StorageQueryExt, StorageTxQueryExt};

mod page;
mod record;

#[async_trait]
pub trait SessionStore: Send + Sync {
    async fn insert_session_record(&self, record: &SessionRecord) -> TalosResult<()>;

    async fn project_child_sessions(
        &self,
        root: &SessionRecord,
        workspace_owner: &str,
        children: &[SessionRecord],
    ) -> TalosResult<()>;

    async fn insert_session_in_workspace(
        &self,
        record: &SessionRecord,
        workspace_owner: &str,
    ) -> TalosResult<()> {
        if workspace_owner != record.user_id {
            return Err(TalosError::new(
                talos_error::ErrorCode::ServiceUnavailable,
                "The Session Store cannot publish Fork history.",
            ));
        }
        self.insert_session_record(record).await
    }

    /// Rejects legacy or imported history before any execution, wakeup, or memory work.
    /// New products create a fresh Session rather than adopting old execution state.
    async fn ensure_execution_session(&self, session_id: &str) -> TalosResult<()>;
    async fn is_inherited_history(&self, session_id: &str) -> TalosResult<bool>;

    async fn get_session_record(&self, session_id: &str) -> TalosResult<Option<SessionBinding>>;

    async fn load_hydrated_session(&self, session_id: &str) -> TalosResult<Option<SessionRecord>>;

    async fn list_hydrated_sessions(
        &self,
        query: &SessionQuery,
    ) -> TalosResult<Vec<(SessionRecord, bool)>>;

    async fn set_session_metadata(
        &self,
        session_id: &str,
        pinned: Option<bool>,
        title: Option<&str>,
    ) -> TalosResult<bool>;

    async fn update_session_settings(
        &self,
        session_id: &str,
        expected: &agent_protocol::SessionSettings,
        settings: &agent_protocol::SessionSettings,
        pinned: Option<bool>,
        title: Option<&str>,
    ) -> TalosResult<Option<bool>>;

    /// Identify an Agent conversation from durable observations, including retired Agents.
    async fn is_agent_conversation(&self, _record: &SessionRecord) -> TalosResult<bool> {
        Ok(false)
    }

    /// Looks up the owning `(agent_id, retired)` for a primary `conversation_session_id`.
    async fn find_agent_conversation(
        &self,
        _session_id: &str,
    ) -> TalosResult<Option<(String, bool)>> {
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
    ) -> TalosResult<Vec<(SessionBinding, String)>>;

    async fn count_session_records(&self, query: &SessionQuery) -> TalosResult<usize>;

    async fn delete_session_record(&self, session_id: &str) -> TalosResult<bool>;

    /// Discards a just-created Session only while it has no durable work.
    async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool>;

    /// Remove only the previously authorized Side branch after execution retirement.
    async fn delete_side_branch(&self, root: &str, ids: &[String]) -> TalosResult<bool>;

    /// Deletes one Primary Session and every Session in its Agent tree.
    async fn delete_session_tree(&self, tree_root_session_id: &str) -> TalosResult<bool>;
}

pub struct SqliteSessionStore {
    #[cfg(any(test, feature = "test-support"))]
    pub(crate) journal: tokio::sync::OnceCell<crate::test_support::Journal>,
    pub(crate) storage: Arc<dyn Storage>,
}

impl SqliteSessionStore {
    /// Check all Session bindings before granting anonymous host-wide maintenance.
    pub async fn has_owner_outside_anonymous_scope(&self, user_id: &str) -> TalosResult<bool> {
        self.storage
            .exists(
                "SELECT 1 FROM sessions WHERE settings IS NOT NULL AND (user_id IS NULL
                 OR user_id NOT IN (?, 'anonymous', 'local')) LIMIT 1",
                &[user_id],
            )
            .await
    }

    async fn begin_ordinary_delete(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<Box<dyn StorageTransaction>>> {
        let mut transaction = self.storage.begin_transaction().await?;
        if transaction
            .exists(
                "SELECT 1 FROM swarm_private_sessions WHERE session_id=?",
                &[session_id],
            )
            .await?
        {
            transaction.rollback().await?;
            return Ok(None);
        }
        Ok(Some(transaction))
    }

    pub(crate) fn session_row(
        record: &SessionRecord,
        workspace_owner: &str,
    ) -> TalosResult<RowBuilder> {
        let mut row = RowBuilder::new();
        row.str("session_key", &record.id)
            .str("kind", record.session_kind.as_str())
            .str("user_id", &record.user_id)
            .str("source_type", record.source_type.as_str())
            .str("source_provider", record.source_provider.as_str())
            .str("provider_kind", record.provider_kind.as_str())
            .opt_str("tree_root_session_id", record.tree_root_session_id.clone())
            .num("created_at", record.created_at)
            .str("workspace_id", &record.workspace_id)
            .opt_str("project_id", record.project_id.clone())
            .opt_str(
                "workspace_user_id",
                (workspace_owner != record.user_id).then(|| workspace_owner.to_owned()),
            )
            .str("title", record::persisted_title(&record.title))
            .num("pinned", i64::from(record.pinned))
            .str("settings", record::encode_session_settings(record)?)
            .str(
                "initial_statistics",
                record::encode_initial_statistics(record)?,
            );
        Ok(row)
    }

    /// Constructs automation persistence on the exact original transaction owner.
    pub fn automation_store(&self) -> crate::automation::goal_loop::SqliteAutomationStore {
        crate::automation::goal_loop::SqliteAutomationStore::new(self.storage.clone())
    }

    pub async fn new(storage: Arc<dyn Storage>) -> TalosResult<Self> {
        Ok(Self {
            storage,
            #[cfg(any(test, feature = "test-support"))]
            journal: Default::default(),
        })
    }

    /// Creates an isolated migrated SQLite `:memory:` Session repository for tests.
    pub async fn in_memory() -> TalosResult<Self> {
        let storage = crate::sqlite_helpers::in_memory_sqlite().await?;
        Self::new(Arc::new(storage)).await
    }
}

#[async_trait]
impl SessionStore for SqliteSessionStore {
    async fn is_agent_conversation(&self, record: &SessionRecord) -> TalosResult<bool> {
        let root_id = record.tree_root_session_id.as_deref().unwrap_or(&record.id);
        self.storage
            .exists(
                "SELECT 1 FROM agents WHERE conversation_session_id=? LIMIT 1",
                &[root_id],
            )
            .await
    }

    async fn find_agent_conversation(
        &self,
        session_id: &str,
    ) -> TalosResult<Option<(String, bool)>> {
        let Some(row) = self
            .storage
            .query_opt(
                "SELECT agent_id, retired FROM agents WHERE conversation_session_id=? LIMIT 1",
                &[session_id],
            )
            .await?
        else {
            return Ok(None);
        };
        let agent_id = row.get_string("agent_id").ok_or_else(|| {
            TalosError::new(
                talos_error::ErrorCode::InternalError,
                "Stored agent conversation binding is missing agent_id.",
            )
        })?;
        let retired = row.get_i64("retired").unwrap_or_default() != 0;
        Ok(Some((agent_id, retired)))
    }

    async fn get_workspace_user_id(&self, session_id: &str) -> TalosResult<Option<String>> {
        Ok(self
            .storage
            .query(
                "SELECT workspace_user_id AS namespace FROM sessions WHERE session_key = ? AND settings IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)",
                &[session_id],
            )
            .await?
            .first()
            .and_then(|r| r.get_string("namespace")))
    }

    async fn is_inherited_history(&self, session_id: &str) -> TalosResult<bool> {
        self.storage
            .exists(
                "SELECT 1 FROM sessions s JOIN inherited_agent_sessions h
          ON h.session_id=coalesce(s.tree_root_session_id,s.session_key) AND h.user_id=s.user_id
          WHERE s.session_key=? AND s.kind='primary' AND s.read_only=1 AND s.settings IS NOT NULL
            AND (s.project_id IS NULL OR EXISTS(SELECT 1 FROM projects p WHERE p.project_id=s.project_id AND p.user_id=h.user_id))",
                &[session_id],
            )
            .await
    }

    async fn ensure_execution_session(&self, session_id: &str) -> TalosResult<()> {
        let rows = self
            .storage
            .query(
                "SELECT read_only FROM sessions WHERE session_key = ? AND settings IS NOT NULL
                 AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)",
                &[session_id],
            )
            .await?;
        match rows.first().and_then(|row| row.get_i64("read_only")) {
            Some(0) => Ok(()),
            Some(1) => Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "This Session is read-only history. Create a new Session to run an Agent.",
            )),
            None => Err(TalosError::new(
                talos_error::ErrorCode::ResourceNotFound,
                "Session not found.",
            )),
            Some(_) => Err(TalosError::internal(
                "Session has an invalid read-only state.",
            )),
        }
    }

    async fn insert_session_record(&self, record: &SessionRecord) -> TalosResult<()> {
        self.insert_session_in_workspace(record, &record.user_id)
            .await
    }

    async fn insert_session_in_workspace(
        &self,
        record: &SessionRecord,
        workspace_owner: &str,
    ) -> TalosResult<()> {
        let row = Self::session_row(record, workspace_owner)?;
        let (sql, params) = row.build_insert("sessions", SESSION_UPSERT_SUFFIX);
        let mut transaction = self.storage.begin_transaction().await?;
        if transaction
            .exists(
                "SELECT 1 FROM swarm_private_sessions WHERE session_id IN (?, ?)",
                &[
                    &record.id,
                    record.tree_root_session_id.as_deref().unwrap_or(&record.id),
                ],
            )
            .await?
        {
            return Err(TalosError::authorization_denied());
        }
        if record.tree_root_session_id.is_none() {
            match record.bound_agent_id.as_deref() {
                None => {
                    if transaction
                        .exists(
                            "SELECT 1 FROM agent_session_roots WHERE session_id=?",
                            &[&record.id],
                        )
                        .await?
                    {
                        transaction.rollback().await?;
                        return Err(TalosError::new(
                            talos_error::ErrorCode::InvalidRequest,
                            "Session ID is reserved for a dedicated Agent conversation.",
                        ));
                    }
                }
                Some(agent_id) => {
                    // A local definition alone cannot establish ownership. Reads derive
                    // this identity from the same published row, including after restart.
                    if !transaction
                        .exists(
                            "SELECT 1 FROM agent_session_roots WHERE writable
                             AND agent_id=? AND session_id=? AND kind=? AND project_id IS NULLIF(?, '')",
                            &[agent_id, &record.id, record.session_kind.as_str(), record.project_id.as_deref().unwrap_or_default()],
                        )
                        .await?
                    {
                        transaction.rollback().await?;
                        return Err(TalosError::new(
                            talos_error::ErrorCode::InvalidRequest,
                            "Agent requires an authorized Session root.",
                        ));
                    }
                }
            }
        }
        if let Some(id) = record.project_id.as_deref() {
            if !transaction
                .exists(
                    "SELECT 1 FROM projects WHERE project_id=? AND user_id=?",
                    &[id, &record.user_id],
                )
                .await?
            {
                transaction.rollback().await?;
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Project binding unavailable.",
                ));
            }
        }
        let inserted = transaction.execute(&sql, &params).await.map_err(|error| {
            if error.to_string().contains("UNIQUE constraint failed") {
                TalosError::new(
                    talos_error::ErrorCode::Conflict,
                    "Agent already has a bound primary conversation.",
                )
            } else {
                error
            }
        })?;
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
                "SELECT 1 FROM sessions WHERE session_key=? AND user_id=?
             AND workspace_id=? AND COALESCE(workspace_user_id, user_id)=?
             AND kind=? AND tree_root_session_id IS NULL AND settings IS NOT NULL
             AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)",
                &[
                    &root.id,
                    &root.user_id,
                    &root.workspace_id,
                    workspace_owner,
                    root.session_kind.as_str(),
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
        if tx
            .exists(
                &format!(
                    "SELECT 1 FROM swarm_private_sessions WHERE session_id IN ({placeholders})"
                ),
                &keys,
            )
            .await?
        {
            return Err(TalosError::authorization_denied());
        }
        let sql = format!(
            "SELECT {} FROM sessions {} WHERE sessions.session_key IN ({placeholders}) AND sessions.settings IS NOT NULL",
            record::SESSION_COLUMNS,
            record::SESSION_AGENT_JOIN
        );
        let mut saved = std::collections::HashMap::new();
        for row in tx.query(&sql, &keys).await? {
            let existing = Self::parse_session_record(&row)?;
            saved.insert(existing.id.clone(), existing);
        }
        for child in children {
            if child.tree_root_session_id.as_deref() != Some(root.id.as_str())
                || child.id == root.id
                || child.session_kind != root.session_kind
                || child.user_id != root.user_id
                || child.workspace_id != root.workspace_id
                || child.project_id != root.project_id
            {
                return Err(TalosError::authorization_denied());
            }
            if let Some(existing) = saved.get(&child.id) {
                if existing.tree_root_session_id != child.tree_root_session_id
                    || existing.session_kind != child.session_kind
                    || existing.provider_kind != child.provider_kind
                    || existing.bound_agent_id != child.bound_agent_id
                    || existing.user_id != root.user_id
                    || existing.workspace_id != root.workspace_id
                    || existing.project_id != root.project_id
                {
                    return Err(TalosError::authorization_denied());
                }
                continue;
            }
            let row = Self::session_row(child, workspace_owner)?;
            let (sql, params) = row.build_insert("sessions", SESSION_UPSERT_SUFFIX);
            let inserted = tx.execute(&sql, &params).await?;
            if inserted == 0 {
                return Err(TalosError::authorization_denied());
            }
        }
        tx.commit().await
    }

    async fn get_session_record(&self, session_id: &str) -> TalosResult<Option<SessionBinding>> {
        let row = self.fetch_session_row(session_id).await?;
        row.as_ref().map(Self::parse_session_record).transpose()
    }

    async fn load_hydrated_session(&self, session_id: &str) -> TalosResult<Option<SessionRecord>> {
        let row = self.fetch_hydrated_session_row(session_id).await?;
        row.as_ref()
            .map(Self::parse_hydrated_session)
            .transpose()
            .map(|entry| entry.map(|(record, _, _)| record))
    }

    async fn list_hydrated_sessions(
        &self,
        query: &SessionQuery,
    ) -> TalosResult<Vec<(SessionRecord, bool)>> {
        let (sql, params) = page::activity_page(query);
        let params_ref = params.iter().map(String::as_str).collect::<Vec<_>>();
        self.storage
            .query(&sql, &params_ref)
            .await?
            .iter()
            .map(|row| {
                Self::parse_hydrated_session(row).map(|(record, active, _)| (record, active))
            })
            .collect()
    }

    async fn set_session_metadata(
        &self,
        session_id: &str,
        pinned: Option<bool>,
        title: Option<&str>,
    ) -> TalosResult<bool> {
        let mut transaction = self.storage.begin_transaction().await?;
        let pinned_num = pinned
            .map(|value| i64::from(value).to_string())
            .unwrap_or_default();
        let affected = transaction
            .execute(
                "UPDATE sessions SET pinned = COALESCE(NULLIF(?, ''), pinned), title = COALESCE(NULLIF(?, ''), title) WHERE session_key = ? AND settings IS NOT NULL AND retired = 0
                 AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)",
                &[&pinned_num, title.unwrap_or_default(), session_id],
            )
            .await?;
        transaction.commit().await?;
        Ok(affected > 0)
    }

    async fn update_session_settings(
        &self,
        session_id: &str,
        expected: &agent_protocol::SessionSettings,
        settings: &agent_protocol::SessionSettings,
        pinned: Option<bool>,
        title: Option<&str>,
    ) -> TalosResult<Option<bool>> {
        let mut transaction = self.storage.begin_transaction().await?;
        let rows = transaction
            .query(
                "SELECT settings, pinned, binding_json FROM sessions WHERE session_key = ? AND settings IS NOT NULL AND retired = 0
                 AND NOT EXISTS (SELECT 1 FROM swarm_private_sessions WHERE session_id=sessions.session_key)",
                &[session_id],
            )
            .await?;
        let Some(row) = rows.first() else {
            transaction.rollback().await?;
            return Ok(None);
        };
        let stored_settings: Option<agent_protocol::SessionSettings> = row
            .get_string("settings")
            .as_deref()
            .map(|raw| crate::sqlite_helpers::decode_json(raw, "Session settings"))
            .transpose()?;
        let current_pinned = row.get_i64("pinned").unwrap_or_default() != 0;
        let next_pinned = pinned.unwrap_or(current_pinned);
        let settings_changed = stored_settings.as_ref() != Some(settings);
        if settings_changed && stored_settings.as_ref() != Some(expected) {
            transaction.rollback().await?;
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Session settings changed.",
            ));
        }
        let encoded_settings = crate::sqlite_helpers::encode_json(settings, "Session settings")?;
        let updated_binding = if settings_changed {
            row.get_string("binding_json")
                .as_deref()
                .map(|raw| update_cleared_context_binding(raw, settings))
                .transpose()?
                .flatten()
        } else {
            None
        };
        let pinned_num = i64::from(next_pinned).to_string();
        if settings_changed || pinned.is_some() || title.is_some() {
            transaction
                .execute(
                    "UPDATE sessions SET settings = ?, pinned = ?, title = COALESCE(NULLIF(?, ''), title),
                     binding_json = COALESCE(NULLIF(?, ''), binding_json)
                     WHERE session_key = ? AND settings IS NOT NULL AND retired = 0",
                    &[&encoded_settings, &pinned_num, title.unwrap_or_default(), updated_binding.as_deref().unwrap_or_default(), session_id],
                )
                .await?;
        }
        transaction.commit().await?;
        Ok(Some(next_pinned))
    }

    async fn list_session_records(&self, query: &SessionQuery) -> TalosResult<Vec<SessionBinding>> {
        Ok(self
            .list_session_bindings(query)
            .await?
            .into_iter()
            .map(|(record, _)| record)
            .collect())
    }

    async fn list_session_bindings(
        &self,
        query: &SessionQuery,
    ) -> TalosResult<Vec<(SessionBinding, String)>> {
        let mut sql = format!(
            "SELECT {},COALESCE(sessions.workspace_user_id,sessions.user_id) AS namespace FROM sessions {}",
            record::SESSION_COLUMNS,
            page::agent_join(query)
        );
        let mut params = Vec::new();
        page::append_session_filters(query, &mut sql, &mut params);
        if query.limit.is_some() || query.offset.is_some() || query.after.is_some() {
            sql.push_str(" ORDER BY sessions.created_at DESC, sessions.session_key ASC");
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
            records.push((record, row.get_string("namespace").unwrap_or_default()));
        }
        Ok(records)
    }

    async fn count_session_records(&self, query: &SessionQuery) -> TalosResult<usize> {
        if query.provider.is_some() {
            let mut count_query = query.clone();
            count_query.limit = None;
            count_query.offset = None;
            return Ok(self.list_session_records(&count_query).await?.len());
        }

        let mut sql = format!(
            "SELECT COUNT(*) as total FROM sessions {}",
            page::agent_join(query)
        );
        let mut params = Vec::new();
        page::append_session_filters(query, &mut sql, &mut params);

        let params_ref = params.iter().map(String::as_str).collect::<Vec<_>>();
        Ok(self
            .storage
            .query_opt(&sql, &params_ref)
            .await?
            .and_then(|row| row.get_i64("total"))
            .unwrap_or_default()
            .max(0) as usize)
    }

    async fn delete_session_record(&self, session_id: &str) -> TalosResult<bool> {
        let Some(mut transaction) = self.begin_ordinary_delete(session_id).await? else {
            return Ok(false);
        };
        transaction
            .execute(
                "DELETE FROM native_session_bindings WHERE session_id = ?",
                &[session_id],
            )
            .await?;
        let retired = transaction
            .execute(
                "UPDATE sessions
                 SET title = '', pinned = 0, settings = NULL, initial_statistics = NULL, project_id = NULL
                 WHERE session_key = ? AND settings IS NOT NULL AND binding_json IS NOT NULL",
                &[session_id],
            )
            .await?;
        let deleted = transaction
            .execute(
                "DELETE FROM sessions WHERE session_key = ? AND settings IS NOT NULL AND binding_json IS NULL",
                &[session_id],
            )
            .await?;
        transaction.commit().await?;
        Ok(retired + deleted > 0)
    }

    async fn discard_unstarted_session(&self, session_id: &str) -> TalosResult<bool> {
        let Some(mut transaction) = self.begin_ordinary_delete(session_id).await? else {
            return Ok(false);
        };
        transaction
            .execute(
                "DELETE FROM native_session_bindings
                 WHERE session_id = ?1
                   AND NOT EXISTS (SELECT 1 FROM sessions AS child
                                   WHERE child.tree_root_session_id = ?1 AND child.session_key <> ?1)",
                &[session_id],
            )
            .await?;
        let retired = transaction
            .execute(
                "UPDATE sessions
                 SET title = '', pinned = 0, settings = NULL, initial_statistics = NULL, project_id = NULL
                 WHERE session_key = ?1 AND settings IS NOT NULL AND binding_json IS NOT NULL
                   AND NOT EXISTS (SELECT 1 FROM sessions AS child
                                   WHERE child.tree_root_session_id = ?1 AND child.session_key <> ?1)",
                &[session_id],
            )
            .await?;
        let deleted = transaction
            .execute(
                "DELETE FROM sessions
                 WHERE session_key = ?1 AND settings IS NOT NULL AND binding_json IS NULL
                   AND NOT EXISTS (SELECT 1 FROM sessions AS child
                                   WHERE child.tree_root_session_id = ?1 AND child.session_key <> ?1)",
                &[session_id],
            )
            .await?;
        transaction.commit().await?;
        Ok(retired + deleted > 0)
    }

    async fn delete_side_branch(&self, root: &str, ids: &[String]) -> TalosResult<bool> {
        let mut tx = self.storage.begin_transaction().await?;
        let mut changed = 0;
        for id in ids {
            if tx
                .exists(
                    "SELECT 1 FROM swarm_private_sessions WHERE session_id=?",
                    &[id],
                )
                .await?
            {
                return Err(TalosError::authorization_denied());
            }
            tx.execute(
                "DELETE FROM native_session_bindings WHERE session_id IN
                 (SELECT session_key FROM sessions WHERE session_key=? AND tree_root_session_id=?)",
                &[id, root],
            )
            .await?;
            changed += tx.execute(
                "UPDATE sessions SET title='', pinned=0, settings=NULL, initial_statistics=NULL, project_id=NULL
                 WHERE session_key=? AND tree_root_session_id=? AND settings IS NOT NULL AND binding_json IS NOT NULL",
                &[id, root],
            ).await?;
            changed += tx.execute(
                "DELETE FROM sessions WHERE session_key=? AND tree_root_session_id=? AND settings IS NOT NULL AND binding_json IS NULL",
                &[id, root],
            ).await?;
        }
        tx.commit().await?;
        Ok(changed > 0)
    }

    async fn delete_session_tree(&self, tree_root_session_id: &str) -> TalosResult<bool> {
        let Some(mut transaction) = self.begin_ordinary_delete(tree_root_session_id).await? else {
            return Ok(false);
        };
        transaction
            .execute(
                "DELETE FROM native_session_bindings
                 WHERE session_id = ?1
                    OR session_id IN (SELECT session_key FROM sessions WHERE tree_root_session_id = ?1)",
                &[tree_root_session_id],
            )
            .await?;
        let retired = transaction
            .execute(
                "UPDATE sessions
                 SET title = '', pinned = 0, settings = NULL, initial_statistics = NULL, project_id = NULL
                 WHERE settings IS NOT NULL AND binding_json IS NOT NULL
                   AND (session_key = ? OR tree_root_session_id = ?)",
                &[tree_root_session_id, tree_root_session_id],
            )
            .await?;
        let deleted = transaction
            .execute(
                "DELETE FROM sessions
                 WHERE settings IS NOT NULL AND binding_json IS NULL
                   AND (session_key = ? OR tree_root_session_id = ?)",
                &[tree_root_session_id, tree_root_session_id],
            )
            .await?;
        transaction.commit().await?;
        Ok(retired + deleted > 0)
    }
}

const SESSION_UPSERT_SUFFIX: &str = " ON CONFLICT(session_key) DO UPDATE SET
    user_id = excluded.user_id,
    source_type = excluded.source_type,
    source_provider = excluded.source_provider,
    provider_kind = excluded.provider_kind,
    tree_root_session_id = excluded.tree_root_session_id,
    created_at = excluded.created_at,
    workspace_id = excluded.workspace_id,
    project_id = excluded.project_id,
    workspace_user_id = excluded.workspace_user_id,
    title = COALESCE(NULLIF(sessions.title, ''), NULLIF(excluded.title, ''), ''),
    pinned = CASE WHEN sessions.pinned <> 0 THEN sessions.pinned ELSE excluded.pinned END,
    settings = COALESCE(sessions.settings, excluded.settings),
    initial_statistics = COALESCE(sessions.initial_statistics, excluded.initial_statistics)
    WHERE sessions.settings IS NULL
      AND sessions.retired = 0
      AND COALESCE(sessions.workspace_user_id, sessions.user_id) = COALESCE(excluded.workspace_user_id, excluded.user_id)
      AND sessions.provider_kind = excluded.provider_kind
      AND sessions.kind = excluded.kind";

fn update_cleared_context_binding(
    raw: &str,
    settings: &agent_protocol::SessionSettings,
) -> TalosResult<Option<String>> {
    let mut value: serde_json::Value =
        crate::sqlite_helpers::decode_json(raw, "Execution session binding")?;
    let Some(cleared) = value
        .get_mut("_cleared_context")
        .and_then(serde_json::Value::as_object_mut)
    else {
        return Ok(None);
    };
    cleared.insert(
        "working_directory".to_string(),
        serde_json::to_value(&settings.current_directory)
            .map_err(|e| TalosError::internal_with_source("Encode Session directory.", e))?,
    );
    cleared.insert(
        "model_selection".to_string(),
        serde_json::to_value(&settings.model_selection)
            .map_err(|e| TalosError::internal_with_source("Encode Session model selection.", e))?,
    );
    cleared.insert(
        "permission_mode".to_string(),
        serde_json::to_value(settings.permission_mode)
            .map_err(|e| TalosError::internal_with_source("Encode Session permission mode.", e))?,
    );
    cleared.insert(
        "environment".to_string(),
        serde_json::to_value(&settings.environment)
            .map_err(|e| TalosError::internal_with_source("Encode Session environment.", e))?,
    );
    serde_json::to_string(&value)
        .map(Some)
        .map_err(|e| TalosError::internal_with_source("Encode execution session binding.", e))
}
