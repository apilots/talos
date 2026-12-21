#[cfg(any(test, feature = "test-support"))]
use std::path::Path;
use std::path::PathBuf;
use std::sync::Arc;

use async_trait::async_trait;
use talos_error::{TalosError, TalosResult};
use talos_storage::{Row, Storage};
use talos_types::ProjectStatus;

use super::ProjectRecord;
use crate::sqlite_helpers::{StorageQueryExt, StorageRowExt};

const PROJECT_SELECT: &str = "SELECT p.project_id,p.state,p.user_id,p.execution_node_id,
    (SELECT COUNT(*) FROM sessions s WHERE s.project_id=p.project_id) AS session_count
    FROM projects p";

#[async_trait]
/// Persist placement and lifecycle only.
pub trait ProjectStore: Send + Sync {
    async fn list_projects(
        &self,
        owner: &str,
        node: Option<&str>,
    ) -> TalosResult<Vec<ProjectRecord>>;

    async fn get_project(&self, project_id: &str) -> TalosResult<Option<ProjectRecord>>;

    /// Returns the current number of projects owned by one user.
    async fn count_projects_for_owner(&self, user_id: &str) -> TalosResult<u64>;

    #[cfg(any(test, feature = "test-support"))]
    async fn create_project(&self, name: &str, directory: &Path) -> TalosResult<ProjectRecord>;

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

    async fn discard_pending_project(&self, id: &str) -> TalosResult<()>;
    async fn pending_projects(&self, user: &str, node: &str) -> TalosResult<Vec<ProjectRecord>>;
    async fn reserve_project(&self, id: &str, user: &str, node: &str) -> TalosResult<()>;
    async fn confirm_project(&self, project: &ProjectRecord) -> TalosResult<()>;
    async fn begin_retirement(&self, project_id: &str) -> TalosResult<()>;
    async fn cancel_retirement(&self, project_id: &str) -> TalosResult<()>;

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
            pending: row.get_string("state").as_deref() == Some("pending"),
            retiring: row.get_string("state").as_deref() == Some("retiring"),
            execution_node_id: row.get_string("execution_node_id").unwrap_or_default(),
            project_id: row.get_string("project_id").unwrap_or_default(),
            name: String::new(),
            user_id: row.get_string("user_id").unwrap_or_default(),
            directory: PathBuf::new(),
            status: ProjectStatus::default(),
            created_at: 0,
            updated_at: 0,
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
    async fn list_projects(
        &self,
        owner: &str,
        node: Option<&str>,
    ) -> TalosResult<Vec<ProjectRecord>> {
        let mut sql = format!("{PROJECT_SELECT} WHERE p.user_id=? AND p.state <> 'retiring'
          AND NOT EXISTS (SELECT 1 FROM agent_nodes d WHERE d.revoked<>0 AND d.node_id=p.execution_node_id AND d.owner_user_id=p.user_id)");
        let mut params = vec![owner];
        if let Some(node) = node {
            sql.push_str(" AND p.execution_node_id=?");
            params.push(node);
        }
        sql.push_str(" ORDER BY p.id DESC");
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

    #[cfg(any(test, feature = "test-support"))]
    async fn create_project(&self, name: &str, directory: &Path) -> TalosResult<ProjectRecord> {
        self.create_project_for_owner(name, directory, "").await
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
        let record = ProjectRecord {
            pending: false,
            retiring: false,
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
        self.reserve_project(&record.project_id, user_id, node_id)
            .await?;
        self.confirm_project(&record).await?;
        Ok(record)
    }

    async fn discard_pending_project(&self, id: &str) -> TalosResult<()> {
        self.storage
            .execute(
                "DELETE FROM projects WHERE project_id=? AND state='pending'",
                &[id],
            )
            .await?;
        Ok(())
    }

    async fn pending_projects(&self, user: &str, node: &str) -> TalosResult<Vec<ProjectRecord>> {
        let sql = format!("{PROJECT_SELECT} WHERE p.user_id=? AND p.execution_node_id=? AND p.state='pending'
            AND NOT EXISTS (SELECT 1 FROM agent_nodes d WHERE d.revoked<>0 AND d.node_id=p.execution_node_id AND d.owner_user_id=p.user_id)");
        let rows = self.storage.query(&sql, &[user, node]).await?;
        Ok(rows.iter().map(Self::parse_project_record).collect())
    }

    async fn reserve_project(&self, id: &str, user: &str, node: &str) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        tx.execute("INSERT INTO projects(project_id,user_id,execution_node_id,state) VALUES(?,?,?,'pending')",&[id,user,node]).await?;
        tx.commit().await
    }

    async fn confirm_project(&self, p: &ProjectRecord) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        if tx.execute("UPDATE projects SET state='active' WHERE project_id=? AND user_id=? AND execution_node_id=? AND state<>'retiring'", &[&p.project_id,&p.user_id,&p.execution_node_id]).await?==0 {
            tx.rollback().await?;
            return Err(TalosError::new(talos_error::ErrorCode::Conflict,"Project binding changed before confirmation."));
        }
        tx.commit().await
    }

    async fn delete_project(&self, id: &str) -> TalosResult<()> {
        let mut tx = self.storage.begin_transaction().await?;
        tx.execute(
            "DELETE FROM projects WHERE project_id=? AND state IN ('retiring','pending')",
            &[id],
        )
        .await?;
        tx.commit().await
    }

    async fn begin_retirement(&self, project_id: &str) -> TalosResult<()> {
        let bound_count = self.count_sessions_bound_to_project(project_id).await?;
        if bound_count > 0 {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                format!("project {} still has bound sessions", project_id),
            ));
        }
        let mut transaction = self.storage.begin_transaction().await?;
        let deleted = transaction.execute(
            "UPDATE projects SET state='retiring' WHERE project_id = ?
             AND NOT EXISTS (SELECT 1 FROM sessions WHERE sessions.project_id = projects.project_id)",
            &[project_id],
        ).await?;
        transaction.commit().await?;
        if deleted == 0 {
            return Err(TalosError::new(
                talos_error::ErrorCode::Conflict,
                format!("project {project_id} still has bound sessions"),
            ));
        }
        Ok(())
    }

    async fn cancel_retirement(&self, project_id: &str) -> TalosResult<()> {
        self.storage
            .execute(
                "UPDATE projects SET state='active' WHERE project_id=? AND state='retiring'",
                &[project_id],
            )
            .await?;
        Ok(())
    }
}
