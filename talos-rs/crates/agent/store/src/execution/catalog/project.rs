//! The Project row is also its import receipt. Replays never overwrite local edits.
use super::*;
use agent_protocol::ProjectDetails;

impl WorkerExecutionStore {
    pub async fn import_project(
        &self,
        user: &str,
        project: ProjectDetails,
    ) -> TalosResult<ProjectDetails> {
        let mut tx = self.pool.begin().await.map_err(database_error)?;
        let saved = Self::import_project_in(&mut tx, user, project).await?;
        tx.commit().await.map_err(database_error)?;
        Ok(saved)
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
            "INSERT INTO project_details(project_id,user_id,name,directory,created_at,updated_at)
            VALUES(?,?,?,?,?,?) ON CONFLICT(project_id) DO NOTHING",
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
        if saved.directory != project.directory {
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
        ids: Vec<String>,
    ) -> TalosResult<agent_protocol::ProjectDetailsList> {
        let rows = sqlx::query_as("SELECT project_id,name,directory,created_at,updated_at FROM project_details
            WHERE user_id=? AND directory IS NOT NULL AND project_id IN (SELECT value FROM json_each(?))
            ORDER BY created_at DESC,project_id")
            .bind(user).bind(encode(&ids)?).fetch_all(&self.pool).await.map_err(database_error)?;
        Ok(agent_protocol::ProjectDetailsList {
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
        let (name,directory,created_at,updated_at) = sqlx::query_as("SELECT name,directory,created_at,updated_at FROM project_details WHERE project_id=? AND user_id=? AND directory IS NOT NULL")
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
        sqlx::query("UPDATE project_details SET name=?, updated_at=? WHERE project_id=? AND user_id=? AND directory IS NOT NULL AND name<>?")
            .bind(name).bind(chrono::Utc::now().timestamp_millis()).bind(id).bind(user).bind(name)
            .execute(&self.pool).await.map_err(database_error)?;
        self.read_project(user, id).await
    }

    pub async fn retire_project(&self, user: &str, id: &str) -> TalosResult<()> {
        if sqlx::query(
            "UPDATE project_details SET name=NULL,directory=NULL WHERE project_id=? AND user_id=?",
        )
        .bind(id)
        .bind(user)
        .execute(&self.pool)
        .await
        .map_err(database_error)?
        .rows_affected()
            == 0
        {
            return Err(TalosError::new(
                ErrorCode::ResourceNotFound,
                "Project not found.",
            ));
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "project_tests.rs"]
mod tests;
