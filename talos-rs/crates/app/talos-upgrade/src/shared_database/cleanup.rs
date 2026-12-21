//! Old namespace ownership and a committed copy are both required for retirement.
use super::{database_error, legacy_table, TABLES};
use sqlx::SqliteConnection;
use std::path::{Path, PathBuf};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_fs::{std_fs, FileLock, FileSystem};

pub(super) struct LegacyExecution {
    source: PathBuf,
    locks: Vec<(PathBuf, FileLock)>,
}

impl LegacyExecution {
    pub fn acquire(target: &Path, catalog: &Path) -> TalosResult<Option<Self>> {
        let directory = target.with_file_name("worker");
        let source = directory.join("execution.sqlite");
        let paths = [
            directory.join("startup.lock"),
            directory.join("execution.lock"),
            source.with_added_extension("worktrees.lock"),
        ];
        let mut found = exists(catalog)?;
        for path in paths.iter().chain(source_files(&source).iter()) {
            if exists(path)? {
                found = true;
                break;
            }
        }
        if !found {
            return Ok(None);
        }
        let mut locks = Vec::new();
        // Fence old-version starts as well as already running old Workers.
        for path in paths {
            let lock = std_fs().try_file_lock(&path)?.ok_or_else(held)?;
            locks.push((path, lock));
        }
        Ok(Some(Self { source, locks }))
    }

    pub fn import_source(&self) -> TalosResult<Option<&Path>> {
        if exists(&self.source)? {
            return Ok(Some(&self.source));
        }
        self.ensure_no_source()?;
        Ok(None)
    }

    pub fn ensure_no_source(&self) -> TalosResult<()> {
        for path in source_files(&self.source) {
            if exists(&path)? {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Legacy execution data has no committed import receipt.",
                ));
            }
        }
        Ok(())
    }

    pub async fn verify_and_remove(self, db: &mut SqliteConnection) -> TalosResult<()> {
        if exists(&self.source)? {
            crate::execution_history::run_worker_execution_upgrade(&self.source).await?;
            sqlx::query("ATTACH DATABASE ? AS prior")
                .bind(
                    self.source
                        .to_str()
                        .ok_or_else(|| TalosError::internal("Invalid journal path."))?,
                )
                .execute(&mut *db)
                .await
                .map_err(database_error)?;
            for &table in TABLES {
                let columns: String = sqlx::query_scalar(
                    "SELECT group_concat(name, ',') FROM pragma_table_info(?, 'main')",
                )
                .bind(table)
                .fetch_one(&mut *db)
                .await
                .map_err(database_error)?;
                let changed: bool = sqlx::query_scalar(&format!("SELECT EXISTS(SELECT {columns} FROM prior.{old} EXCEPT SELECT {columns} FROM main.{table}) OR EXISTS(SELECT {columns} FROM main.{table} EXCEPT SELECT {columns} FROM prior.{old})", old=legacy_table(table)))
                    .fetch_one(&mut *db).await.map_err(database_error)?;
                let advanced: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM prior.sqlite_sequence p WHERE p.name=?
                     AND p.seq>COALESCE((SELECT MAX(seq) FROM main.sqlite_sequence WHERE name=?),0))",
                ).bind(legacy_table(table)).bind(table).fetch_one(&mut *db).await.map_err(database_error)?;
                if changed || advanced {
                    return Err(TalosError::new(
                        ErrorCode::Conflict,
                        "Legacy execution data changed after import; the source was retained.",
                    ));
                }
            }
            detach_checkpointed(db).await?;
        }
        remove_source(&self.source).await?;
        self.remove_locks().await
    }

    pub async fn remove_locks(self) -> TalosResult<()> {
        // Keep the startup fence in place until the other legacy names are gone.
        for (path, _) in self.locks.iter().rev() {
            remove_file(path).await?;
        }
        Ok(())
    }
}

pub(super) async fn detach_checkpointed(db: &mut SqliteConnection) -> TalosResult<()> {
    let (busy, _, _): (i64, i64, i64) = sqlx::query_as("PRAGMA prior.wal_checkpoint(TRUNCATE)")
        .fetch_one(&mut *db)
        .await
        .map_err(database_error)?;
    if busy != 0 {
        return Err(held());
    }
    sqlx::query("DETACH DATABASE prior")
        .execute(&mut *db)
        .await
        .map_err(database_error)?;
    Ok(())
}

pub(super) async fn remove_source(source: &Path) -> TalosResult<()> {
    for path in source_files(source) {
        remove_file(&path).await?;
    }
    Ok(())
}

pub(super) fn source_files(source: &Path) -> [PathBuf; 3] {
    [
        auxiliary(source, "-wal"),
        auxiliary(source, "-shm"),
        source.to_owned(),
    ]
}

fn auxiliary(source: &Path, suffix: &str) -> PathBuf {
    let mut path = source.as_os_str().to_os_string();
    path.push(suffix);
    path.into()
}
pub(super) fn exists(path: &Path) -> TalosResult<bool> {
    path.try_exists()
        .map_err(|error| TalosError::internal_with_source("Inspect legacy Worker storage.", error))
}
fn held() -> TalosError {
    TalosError::new(
        ErrorCode::SessionHeld,
        "Legacy Worker execution namespace is still in use.",
    )
}

async fn remove_file(path: &Path) -> TalosResult<()> {
    match tokio::fs::remove_file(path).await {
        Ok(()) => Ok(()),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(TalosError::internal_with_source(
            "Remove retired Worker storage.",
            error,
        )),
    }
}
