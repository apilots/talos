use std::path::{Path, PathBuf};
use std::sync::Arc;

use async_trait::async_trait;
use talos_error::{TalosError, TalosResult};
use talos_storage::{Row, Storage};
use talos_types::{ProjectPatch, ProjectStatus};

use super::ProjectRecord;
use crate::sqlite_helpers::{talos_error_is_unique_violation, StorageQueryExt, StorageRowExt};

const PROJECT_SELECT: &str = "SELECT p.project_id, p.name, p.user_id, p.execution_node_id, p.directory, p.created_at, p.updated_at, COUNT(s.session_key) AS session_count FROM projects p LEFT JOIN sessions s ON s.project_id = p.project_id";
const PROJECT_GROUP_BY: &str = "GROUP BY p.project_id, p.name, p.user_id, p.execution_node_id, p.directory, p.created_at, p.updated_at";

#[async_trait]
/// Persist project records; callers lend paths and implementations own stored copies.
pub trait ProjectStore: Send + Sync {
    async fn list_projects(&self) -> TalosResult<Vec<ProjectRecord>>;

    async fn get_project(&self, project_id: &str) -> TalosResult<Option<ProjectRecord>>;

    /// Returns the current number of projects owned by one user.
    async fn count_projects_for_owner(&self, user_id: &str) -> TalosResult<u64>;

    async fn create_project(&self, name: &str, directory: &Path) -> TalosResult<ProjectRecord>;

    async fn create_project_for_owner(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
    ) -> TalosResult<ProjectRecord>;

    /// Create one immutable owner/node/directory binding after Worker path validation.
    async fn create_project_on_node(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
        node_id: &str,
    ) -> TalosResult<ProjectRecord>;

    async fn patch_project(
        &self,
        project_id: &str,
        patch: &ProjectPatch,
    ) -> TalosResult<Option<ProjectRecord>>;

    async fn delete_project(&self, project_id: &str) -> TalosResult<()>;
}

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
        ProjectRecord {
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

    async fn count_sessions_bound_to_project(&self, project_id: &str) -> TalosResult<i64> {
        let sql = "SELECT COUNT(*) AS count FROM sessions WHERE project_id = ?";
        Ok(self
            .storage
            .query_opt(sql, &[project_id])
            .await?
            .and_then(|row| row.get_i64("count"))
            .unwrap_or_default())
    }
}

#[async_trait]
impl ProjectStore for StorageProjectStore {
    async fn list_projects(&self) -> TalosResult<Vec<ProjectRecord>> {
        let sql = format!("{PROJECT_SELECT} {PROJECT_GROUP_BY} ORDER BY p.created_at DESC");
        let rows = self.storage.query(&sql, &[]).await?;
        Ok(rows.iter().map(Self::parse_project_record).collect())
    }

    async fn get_project(&self, project_id: &str) -> TalosResult<Option<ProjectRecord>> {
        let sql = format!("{PROJECT_SELECT} WHERE p.project_id = ? {PROJECT_GROUP_BY}");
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
                "SELECT COUNT(*) AS project_count FROM projects WHERE user_id = ?",
                &[user_id],
            )
            .await?
            .ok_or_else(|| TalosError::internal("count projects returned no aggregate row"))?;
        row.req_u64("project_count", "count projects returned an invalid total")
    }

    async fn create_project(&self, name: &str, directory: &Path) -> TalosResult<ProjectRecord> {
        self.create_project_for_owner(name, directory, "").await
    }

    async fn create_project_for_owner(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
    ) -> TalosResult<ProjectRecord> {
        self.create_project_on_node(name, directory, user_id, "embedded")
            .await
    }

    async fn create_project_on_node(
        &self,
        name: &str,
        directory: &Path,
        user_id: &str,
        node_id: &str,
    ) -> TalosResult<ProjectRecord> {
        let now = chrono::Utc::now().timestamp_millis();
        let record = ProjectRecord {
            execution_node_id: node_id.to_owned(),
            project_id: uuid::Uuid::now_v7().to_string(),
            name: name.to_string(),
            user_id: user_id.to_string(),
            directory: directory.to_path_buf(),
            status: ProjectStatus::default(),
            created_at: now,
            updated_at: now,
            session_count: 0,
        };
        let directory = record.directory.to_string_lossy().into_owned();
        let now_str = now.to_string();
        let params: [&str; 7] = [
            &record.project_id,
            &record.name,
            &record.user_id,
            &record.execution_node_id,
            &directory,
            &now_str,
            &now_str,
        ];
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute("INSERT INTO projects(project_id, name, user_id, execution_node_id, directory, created_at, updated_at) VALUES (?, ?, ?, ?, ?, ?, ?)", &params)
            .await
            .map_err(|error| {
                if talos_error_is_unique_violation(&error) {
                    TalosError::from_source(talos_error::ErrorCode::Conflict, "Project directory already exists for this user and Worker", error)
                } else {
                    error
                }
            })?;
        transaction.commit().await?;
        Ok(record)
    }

    async fn patch_project(
        &self,
        project_id: &str,
        patch: &ProjectPatch,
    ) -> TalosResult<Option<ProjectRecord>> {
        let Some(mut record) = self.get_project(project_id).await? else {
            return Ok(None);
        };
        if let Some(name) = patch.name.as_ref() {
            record.name = name.clone();
        }
        record.updated_at = chrono::Utc::now().timestamp_millis();
        let mut transaction = self.storage.begin_transaction().await?;
        transaction
            .execute(
                "UPDATE projects SET name = ?, updated_at = ? WHERE project_id = ?",
                &[&record.name, &record.updated_at.to_string(), project_id],
            )
            .await?;
        transaction.commit().await?;
        Ok(Some(record))
    }

    async fn delete_project(&self, project_id: &str) -> TalosResult<()> {
        let bound_count = self.count_sessions_bound_to_project(project_id).await?;
        if bound_count > 0 {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("project {} still has bound sessions", project_id),
            ));
        }
        let mut transaction = self.storage.begin_transaction().await?;
        let deleted = transaction
            .execute(
                "DELETE FROM projects WHERE project_id = ?
                  AND NOT EXISTS (SELECT 1 FROM sessions WHERE sessions.project_id = projects.project_id)
                  AND (projects.execution_node_id <> 'embedded' OR NOT EXISTS (
                      SELECT 1 FROM files WHERE files.project_id = projects.project_id AND files.storage_id IS NOT NULL
                  ))",
                &[project_id],
            )
            .await?;
        transaction.commit().await?;
        if deleted == 0 && self.get_project(project_id).await?.is_some() {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                format!("project {project_id} still has bound sessions or files"),
            ));
        }
        Ok(())
    }
}
