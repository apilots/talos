//! The Project row is also its import receipt. Replays never overwrite local edits.
use super::*;
use agent_protocol::ProjectDetails;

impl WorkerExecutionStore {
    pub async fn import_project(
        &self,
        user: &str,
        project: ProjectDetails,
    ) -> TalosResult<ProjectDetails> {
        self.storage
            .with_write_tx(async |tx| Self::import_project_in(tx, user, project).await)
            .await
    }

    pub(in crate::execution) async fn import_project_in(
        db: &mut sqlx::SqliteConnection,
        user: &str,
        project: ProjectDetails,
    ) -> TalosResult<ProjectDetails> {
        if user.trim().is_empty()
            || project.project_id.trim().is_empty()
            || !Path::new(&project.directory).is_absolute()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Project import requires an owner, ID and absolute directory.",
            ));
        }
        sqlx::query(
            "INSERT INTO projects(project_id,user_id,name,directory,created_at,updated_at)
            VALUES(?,?,?,?,?,?)
            ON CONFLICT(project_id) DO UPDATE SET
                name=excluded.name,
                directory=excluded.directory,
                created_at=excluded.created_at,
                updated_at=excluded.updated_at
            WHERE projects.user_id=excluded.user_id
              AND projects.directory IS NULL
              AND projects.state='pending'
              AND projects.updated_at=0",
        )
        .bind(&project.project_id)
        .bind(user)
        .bind(&project.name)
        .bind(&project.directory)
        .bind(project.created_at)
        .bind(project.updated_at)
        .execute(&mut *db)
        .await
        .map_err(|error| {
            if error
                .as_database_error()
                .is_some_and(|e| e.is_unique_violation())
            {
                TalosError::new(
                    ErrorCode::Conflict,
                    "Project directory already exists for this user and Computer.",
                )
            } else {
                database_error(error)
            }
        })?;
        let saved = Self::read_project_on(db, user, &project.project_id).await?;
        let canonical_match = saved.directory == project.directory
            || matches!(
                (
                    std::fs::canonicalize(&saved.directory),
                    std::fs::canonicalize(&project.directory),
                ),
                (Ok(left), Ok(right)) if left == right
            );
        if !canonical_match {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Project directory does not match its original binding.",
            ));
        }
        Ok(saved)
    }

    pub async fn list_project_details(
        &self,
        user: &str,
        query: agent_protocol::ProjectListQuery,
    ) -> TalosResult<agent_protocol::ProjectDetailsList> {
        // Race late imports on the same primary key. Never retire a committed project.
        let fenced_ids = if query.interrupted_ids.is_empty() {
            Vec::new()
        } else {
            self.storage.with_write_tx(async |tx| {
            sqlx::query_scalar(
                "INSERT INTO projects(project_id,user_id,state,created_at,updated_at)
                 SELECT value,?,'retiring',0,-1 FROM json_each(?) WHERE value IN (SELECT value FROM json_each(?))
                 ON CONFLICT(project_id) DO UPDATE SET name=NULL,directory=NULL,updated_at=-1
                 WHERE projects.user_id=excluded.user_id AND projects.directory IS NULL
                 RETURNING project_id",
            )
            .bind(user)
            .bind(encode(&query.interrupted_ids)?)
            .bind(encode(&query.ids)?)
            .fetch_all(&mut **tx)
            .await
            .map_err(database_error)
            }).await?
        };
        let rows = sqlx::query_as("SELECT project_id,name,directory,created_at,updated_at FROM projects
            WHERE user_id=? AND directory IS NOT NULL AND project_id IN (SELECT value FROM json_each(?))
            ORDER BY created_at DESC,project_id")
            .bind(user).bind(encode(&query.ids)?).fetch_all(&self.pool).await.map_err(database_error)?;
        Ok(agent_protocol::ProjectDetailsList {
            fenced_ids,
            projects: rows
                .into_iter()
                .map(
                    |(project_id, name, directory, created_at, updated_at)| ProjectDetails {
                        project_id,
                        name,
                        directory,
                        created_at,
                        updated_at,
                    },
                )
                .collect(),
        })
    }

    pub async fn read_project(&self, user: &str, id: &str) -> TalosResult<ProjectDetails> {
        let mut db = self.pool.acquire().await.map_err(database_error)?;
        Self::read_project_on(&mut db, user, id).await
    }

    async fn read_project_on(
        db: &mut sqlx::SqliteConnection,
        user: &str,
        id: &str,
    ) -> TalosResult<ProjectDetails> {
        let (name,directory,created_at,updated_at) = sqlx::query_as("SELECT name,directory,created_at,updated_at FROM projects WHERE project_id=? AND user_id=? AND directory IS NOT NULL")
            .bind(id).bind(user).fetch_optional(db).await.map_err(database_error)?
            .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound,"Project not found."))?;
        Ok(ProjectDetails {
            project_id: id.to_owned(),
            name,
            directory,
            created_at,
            updated_at,
        })
    }

    pub async fn rename_project(
        &self,
        user: &str,
        id: &str,
        name: &str,
    ) -> TalosResult<ProjectDetails> {
        sqlx::query("UPDATE projects SET name=?, updated_at=? WHERE project_id=? AND user_id=? AND directory IS NOT NULL AND name<>?")
            .bind(name).bind(chrono::Utc::now().timestamp_millis()).bind(id).bind(user).bind(name)
            .execute(&self.pool).await.map_err(database_error)?;
        self.read_project(user, id).await
    }

    pub async fn retire_project(&self, user: &str, id: &str) -> TalosResult<()> {
        self.storage
            .with_write_tx(async |tx| {
                // A failed file check rolls back the tombstone. Upload admission
                // takes the same SQLite writer lock before checking the Project.
                let retired = sqlx::query(
                    "INSERT INTO projects(project_id,user_id,state,created_at,updated_at)
                 VALUES(?,?,'retiring',0,0) ON CONFLICT(project_id) DO UPDATE SET name=NULL,directory=NULL,state='retiring'
                 WHERE projects.user_id=excluded.user_id",
                )
                .bind(id)
                .bind(user)
                .execute(&mut **tx)
                .await
                .map_err(database_error)?;
                if retired.rows_affected() == 0 {
                    return Err(TalosError::new(
                        ErrorCode::ResourceNotFound,
                        "Project not found.",
                    ));
                }
                if crate::file::project_file_count(tx, id).await? != 0 {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        format!("project {id} still has files"),
                    ));
                }
                Ok(())
            })
            .await
    }
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod tests;
