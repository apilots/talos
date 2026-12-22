use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_storage::{Row, Storage, StorageTransaction};
use talos_types::ProjectStatus;

use super::ProjectRecord;
use crate::sqlite_helpers::{StorageQueryExt, StorageRowExt};

const PROJECT_SELECT: &str = "SELECT p.project_id, p.state, p.user_id, p.execution_node_id,
    p.name, p.directory, p.created_at, p.updated_at,
    (SELECT COUNT(*) FROM sessions s WHERE s.project_id = p.project_id AND s.registered = 1) AS session_count
    FROM projects p";

/// Single-transaction persistence interface over the unified `projects` table.
#[async_trait]
pub trait ProjectStore: Send + Sync {
    async fn list_projects(
        &self,
        owner: &str,
        node: Option<&str>,
    ) -> TalosResult<Vec<ProjectRecord>>;

    async fn get_project(&self, project_id: &str) -> TalosResult<Option<ProjectRecord>>;

    /// Returns the current number of active projects owned by one user.
    async fn count_projects_for_owner(&self, user_id: &str) -> TalosResult<u64>;

    async fn create_project(
        &self,
        project_id: &str,
        user_id: &str,
        execution_node_id: &str,
        name: &str,
        directory: &Path,
        now_ms: i64,
    ) -> TalosResult<ProjectRecord>;

    async fn rename_project(
        &self,
        project_id: &str,
        user_id: &str,
        name: &str,
        now_ms: i64,
    ) -> TalosResult<ProjectRecord>;

    async fn delete_project(&self, project_id: &str, user_id: &str) -> TalosResult<()>;

    #[cfg(any(test, feature = "test-support"))]
    async fn create_project_for_owner(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
    ) -> TalosResult<ProjectRecord>;

    #[cfg(any(test, feature = "test-support"))]
    async fn create_project_on_node(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
        node_id: &str,
    ) -> TalosResult<ProjectRecord>;
}

/// SQLite-backed implementation of [`ProjectStore`].
pub struct StorageProjectStore {
    storage: Arc<dyn Storage>,
}

impl StorageProjectStore {
    pub async fn new(storage: Arc<dyn Storage>) -> TalosResult<Self> {
        Ok(Self { storage })
    }

    /// Creates an isolated migrated SQLite `:memory:` project store for tests.
    pub async fn in_memory() -> TalosResult<Self> {
        let storage = crate::sqlite_helpers::in_memory_sqlite().await?;
        Self::new(Arc::new(storage)).await
    }

    fn parse_project_record(row: &Row) -> ProjectRecord {
        let state = row.get_string("state");
        ProjectRecord {
            pending: state.as_deref() == Some("pending"),
            retiring: state.as_deref() == Some("retiring"),
            execution_node_id: row.get_string("execution_node_id").unwrap_or_default(),
            project_id: row.get_string("project_id").unwrap_or_default(),
            name: row.get_string("name").unwrap_or_default(),
            user_id: row.get_string("user_id").unwrap_or_default(),
            directory: row
                .get_string("directory")
                .map(PathBuf::from)
                .unwrap_or_default(),
            status: ProjectStatus::default(),
            created_at: row.get_i64("created_at").unwrap_or_default(),
            updated_at: row.get_i64("updated_at").unwrap_or_default(),
            session_count: row.get_i64("session_count").unwrap_or_default(),
        }
    }

    async fn rollback_err<T>(tx: Box<dyn StorageTransaction>, err: TalosError) -> TalosResult<T> {
        let _ = tx.rollback().await;
        Err(err)
    }
}

#[async_trait]
impl ProjectStore for StorageProjectStore {
    async fn list_projects(
        &self,
        owner: &str,
        node: Option<&str>,
    ) -> TalosResult<Vec<ProjectRecord>> {
        let mut sql = format!(
            "{PROJECT_SELECT} WHERE p.user_id = ? AND p.state = 'active'
          AND NOT EXISTS (SELECT 1 FROM agent_nodes d WHERE d.revoked<>0 AND d.node_id=p.execution_node_id AND d.owner_user_id=p.user_id)"
        );
        let mut params = vec![owner];
        if let Some(node) = node {
            sql.push_str(" AND p.execution_node_id = ?");
            params.push(node);
        }
        sql.push_str(" ORDER BY p.created_at DESC, p.id DESC");
        let rows = self.storage.query(&sql, &params).await?;
        Ok(rows.iter().map(Self::parse_project_record).collect())
    }

    async fn get_project(&self, project_id: &str) -> TalosResult<Option<ProjectRecord>> {
        let sql = format!("{PROJECT_SELECT} WHERE p.project_id = ?");
        Ok(self
            .storage
            .query_opt(&sql, &[project_id])
            .await?
            .map(|row| Self::parse_project_record(&row)))
    }

    async fn count_projects_for_owner(&self, user_id: &str) -> TalosResult<u64> {
        let row = self
            .storage
            .query_opt(
                "SELECT COUNT(*) AS project_count FROM projects p WHERE user_id = ? AND state='active'
                  AND NOT EXISTS (SELECT 1 FROM agent_nodes d WHERE d.revoked<>0 AND d.node_id=p.execution_node_id AND d.owner_user_id=p.user_id)",
                &[user_id],
            )
            .await?
            .ok_or_else(|| TalosError::internal("count projects returned no aggregate row"))?;
        row.req_u64("project_count", "count projects returned an invalid total")
    }

    async fn create_project(
        &self,
        project_id: &str,
        user_id: &str,
        execution_node_id: &str,
        name: &str,
        directory: &Path,
        now_ms: i64,
    ) -> TalosResult<ProjectRecord> {
        if project_id.trim().is_empty()
            || user_id.trim().is_empty()
            || execution_node_id.trim().is_empty()
            || !directory.is_absolute()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Project creation requires an owner, ID, node and absolute directory.",
            ));
        }
        let dir_str = directory
            .to_str()
            .ok_or_else(|| TalosError::internal("Invalid project path"))?;
        let now_str = now_ms.to_string();

        let mut tx = self.storage.begin_transaction().await?;
        let duplicate_dir = match tx
            .query(
                "SELECT 1 FROM projects WHERE user_id = ? AND directory = ? LIMIT 1",
                &[user_id, dir_str],
            )
            .await
        {
            Ok(rows) => !rows.is_empty(),
            Err(err) => return Self::rollback_err(tx, err).await,
        };
        if duplicate_dir {
            return Self::rollback_err(
                tx,
                TalosError::new(
                    ErrorCode::Conflict,
                    "Project directory already exists for this user and Computer.",
                ),
            )
            .await;
        }
        let duplicate_id = match tx
            .query(
                "SELECT 1 FROM projects WHERE project_id = ? LIMIT 1",
                &[project_id],
            )
            .await
        {
            Ok(rows) => !rows.is_empty(),
            Err(err) => return Self::rollback_err(tx, err).await,
        };
        if duplicate_id {
            return Self::rollback_err(
                tx,
                TalosError::new(ErrorCode::Conflict, "Project ID already exists."),
            )
            .await;
        }
        if let Err(err) = tx
            .execute(
                "INSERT INTO projects(project_id, user_id, execution_node_id, state, name, directory, created_at, updated_at)
                 VALUES(?, ?, ?, 'active', ?, ?, ?, ?)",
                &[
                    project_id,
                    user_id,
                    execution_node_id,
                    name,
                    dir_str,
                    &now_str,
                    &now_str,
                ],
            )
            .await
        {
            return Self::rollback_err(tx, err).await;
        }
        tx.commit().await?;

        Ok(ProjectRecord {
            execution_node_id: execution_node_id.to_owned(),
            pending: false,
            retiring: false,
            project_id: project_id.to_owned(),
            name: name.to_owned(),
            user_id: user_id.to_owned(),
            directory: directory.to_path_buf(),
            status: ProjectStatus::default(),
            created_at: now_ms,
            updated_at: now_ms,
            session_count: 0,
        })
    }

    async fn rename_project(
        &self,
        project_id: &str,
        user_id: &str,
        name: &str,
        now_ms: i64,
    ) -> TalosResult<ProjectRecord> {
        let mut tx = self.storage.begin_transaction().await?;
        let now_str = now_ms.to_string();
        if let Err(err) = tx
            .execute(
                "UPDATE projects SET name = ?, updated_at = ?
                 WHERE project_id = ? AND user_id = ? AND state = 'active' AND directory IS NOT NULL AND name IS NOT ?",
                &[name, &now_str, project_id, user_id, name],
            )
            .await
        {
            return Self::rollback_err(tx, err).await;
        }
        let sql = format!(
            "{PROJECT_SELECT} WHERE p.project_id = ? AND p.user_id = ? AND p.state = 'active' AND p.directory IS NOT NULL"
        );
        let rows = match tx.query(&sql, &[project_id, user_id]).await {
            Ok(rows) => rows,
            Err(err) => return Self::rollback_err(tx, err).await,
        };
        let Some(row) = rows.into_iter().next() else {
            return Self::rollback_err(
                tx,
                TalosError::new(ErrorCode::ResourceNotFound, "Project not found."),
            )
            .await;
        };
        tx.commit().await?;
        Ok(Self::parse_project_record(&row))
    }

    async fn delete_project(&self, project_id: &str, user_id: &str) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        let owned = match tx
            .query(
                "SELECT 1 FROM projects WHERE project_id = ? AND user_id = ? LIMIT 1",
                &[project_id, user_id],
            )
            .await
        {
            Ok(rows) => !rows.is_empty(),
            Err(err) => return Self::rollback_err(tx, err).await,
        };
        if !owned {
            return Self::rollback_err(
                tx,
                TalosError::new(ErrorCode::ResourceNotFound, "Project not found."),
            )
            .await;
        }
        let has_sessions = match tx
            .query(
                "SELECT 1 FROM sessions WHERE project_id = ? AND registered = 1 LIMIT 1",
                &[project_id],
            )
            .await
        {
            Ok(rows) => !rows.is_empty(),
            Err(err) => return Self::rollback_err(tx, err).await,
        };
        if has_sessions {
            return Self::rollback_err(
                tx,
                TalosError::new(
                    ErrorCode::Conflict,
                    format!("project {project_id} still has bound sessions"),
                ),
            )
            .await;
        }
        let has_files_table = match tx
            .query(
                "SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'files' LIMIT 1",
                &[],
            )
            .await
        {
            Ok(rows) => !rows.is_empty(),
            Err(err) => return Self::rollback_err(tx, err).await,
        };
        if has_files_table {
            let has_files = match tx
                .query(
                    "SELECT 1 FROM files WHERE storage_id IS NOT NULL AND project_id = ? LIMIT 1",
                    &[project_id],
                )
                .await
            {
                Ok(rows) => !rows.is_empty(),
                Err(err) => return Self::rollback_err(tx, err).await,
            };
            if has_files {
                return Self::rollback_err(
                    tx,
                    TalosError::new(
                        ErrorCode::Conflict,
                        format!("project {project_id} still has files"),
                    ),
                )
                .await;
            }
        }
        if let Err(err) = tx
            .execute(
                "DELETE FROM projects WHERE project_id = ? AND user_id = ?",
                &[project_id, user_id],
            )
            .await
        {
            return Self::rollback_err(tx, err).await;
        }
        tx.commit().await
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn create_project_for_owner(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
    ) -> TalosResult<ProjectRecord> {
        self.create_project_on_node(name, directory, user_id, "embedded")
            .await
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn create_project_on_node(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
        node_id: &str,
    ) -> TalosResult<ProjectRecord> {
        let now = chrono::Utc::now().timestamp_millis();
        let id = uuid::Uuid::now_v7().to_string();
        self.create_project(&id, user_id, node_id, name, directory, now)
            .await
    }
}
