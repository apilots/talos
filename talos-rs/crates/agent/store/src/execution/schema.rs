use super::*;

impl WorkerExecutionStore {
    /// Under exclusive startup ownership, certify the source before the offline
    /// upgrader writes any staged Turn records. A valid older prefix may upgrade.
    pub async fn verify_upgrade_source(path: &Path) -> TalosResult<()> {
        if !tokio::fs::try_exists(path).await.map_err(|error| {
            TalosError::internal_with_source("Inspect Worker execution database.", error)
        })? {
            return Ok(());
        }
        let pool = connect(connection_options(path).read_only(true)).await?;
        let result = validate_ledger(&pool, OpenMode::ExclusiveInitializer).await;
        pool.close().await;
        result.map(|_| ())
    }

    /// Only a maintenance owner may open or upgrade the database this way.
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
        let version = validate_ledger(&pool, OpenMode::ExclusiveInitializer).await?;
        if version.is_some_and(|v| v < TURN_LOG_SCHEMA_VERSION) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Run Worker Upgrade before opening this execution database.",
            ));
        }
        let store = Self::from_pool(path, pool, OpenMode::ExclusiveInitializer);
        let mut tx = store.pool.begin().await.map_err(database_error)?;
        if let Some(version @ 13..=18) = version {
            store.verify_legacy_deliveries(&mut tx, version).await?;
        }
        MIGRATOR.run_direct(&mut *tx).await.map_err(|error| {
            TalosError::internal_with_source("Initialize Worker execution storage.", error)
        })?;
        tx.commit().await.map_err(database_error)?;
        Ok(store)
    }

    /// Join without creating storage, changing journal mode, migrating, or repairing logs.
    /// The caller must hold the namespace lease while validating and using the store.
    pub async fn open_current(path: &Path) -> TalosResult<Self> {
        let pool = connect(connection_options(path).create_if_missing(false)).await?;
        validate_ledger(&pool, OpenMode::SharedJoin).await?;
        Ok(Self::from_pool(path, pool, OpenMode::SharedJoin))
    }
}

// A migrator can fill in a missing migration before discovering a checksum
// mismatch later in the ledger. Validate the entire applied prefix first.
async fn validate_ledger(pool: &SqlitePool, mode: OpenMode) -> TalosResult<Option<i64>> {
    let has_ledger: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type='table' AND name='_sqlx_migrations')",
    )
    .fetch_one(pool)
    .await
    .map_err(database_error)?;
    if !has_ledger {
        let nonempty: bool = sqlx::query_scalar(
            "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE name NOT GLOB 'sqlite_*')",
        )
        .fetch_one(pool)
        .await
        .map_err(database_error)?;
        if nonempty || mode == OpenMode::SharedJoin {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Worker execution database has no migration ledger.",
            ));
        }
        return Ok(None);
    }
    let applied: Vec<(i64, i64, Vec<u8>)> =
        sqlx::query_as("SELECT version, success, checksum FROM _sqlx_migrations ORDER BY version")
            .fetch_all(pool)
            .await
            .map_err(database_error)?;
    let mut applied = applied.into_iter();
    let mut latest = 0;
    for m in MIGRATOR
        .iter()
        .filter(|m| !m.migration_type.is_down_migration())
    {
        let Some((version, success, checksum)) = applied.next() else {
            if mode == OpenMode::ExclusiveInitializer {
                break;
            }
            return Err(ledger_error(m.version, "missing"));
        };
        if version < m.version {
            return Err(ledger_error(version, "unknown"));
        }
        if version > m.version {
            return Err(ledger_error(m.version, "missing"));
        }
        if success != 1 {
            return Err(ledger_error(version, "dirty"));
        }
        if checksum != m.checksum.as_ref() {
            return Err(ledger_error(version, "checksum mismatch"));
        }
        latest = version;
    }
    if let Some((version, ..)) = applied.next() {
        return Err(ledger_error(version, "unknown"));
    }
    Ok(Some(latest))
}

fn ledger_error(version: i64, reason: &str) -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        format!("Worker execution storage migration {version} is {reason}."),
    )
}
