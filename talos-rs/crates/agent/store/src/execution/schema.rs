use super::*;

impl WorkerExecutionStore {
    /// Create an isolated journal for callers without an application startup.
    pub async fn open(path: &Path) -> TalosResult<Self> {
        if let Some(parent) = path.parent() {
            tokio::fs::create_dir_all(parent).await.map_err(|error| {
                TalosError::internal_with_source("Create Worker execution directory.", error)
            })?;
        }
        let pool = connect(
            connection_options(path)
                .create_if_missing(true)
                .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal),
        )
        .await?;
        let empty: bool = sqlx::query_scalar(
            "SELECT NOT EXISTS(SELECT 1 FROM sqlite_master WHERE name NOT GLOB 'sqlite_*')",
        )
        .fetch_one(&pool)
        .await
        .map_err(database_error)?;
        if empty {
            let mut tx = pool.begin().await.map_err(database_error)?;
            sqlx::raw_sql(EXECUTION_SCHEMA)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            sqlx::raw_sql(EXECUTION_ACTIVATION)
                .execute(&mut *tx)
                .await
                .map_err(database_error)?;
            tx.commit().await.map_err(database_error)?;
        }
        check_schema(&pool).await?;
        Ok(Self::from_pool(path, pool, OpenMode::ExclusiveInitializer))
    }

    /// Join without creating storage, changing journal mode, migrating, or repairing logs.
    pub async fn open_current(path: &Path) -> TalosResult<Self> {
        let pool = connect(connection_options(path).create_if_missing(false)).await?;
        check_schema(&pool).await?;
        Ok(Self::from_pool(path, pool, OpenMode::SharedJoin))
    }
}

async fn check_schema(pool: &SqlitePool) -> TalosResult<()> {
    let valid: bool = sqlx::query_scalar(
        "SELECT user_version=1 AND EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='execution_sessions') FROM pragma_user_version",
    ).fetch_one(pool).await.map_err(database_error)?;
    if !valid {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Run Upgrade before opening this execution database.",
        ));
    }
    Ok(())
}
