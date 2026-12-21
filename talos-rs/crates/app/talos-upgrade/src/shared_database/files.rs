//! The standalone catalog contains metadata only. Object keys and bodies stay in place.
use super::{cleanup, database_error};
use sqlx::{Connection, SqliteConnection};
use std::path::Path;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(super) async fn upgrade(db: &mut SqliteConnection, source: &Path) -> TalosResult<()> {
    // Execution v1 predates the shared file catalog.
    let mut tx = db.begin().await.map_err(database_error)?;
    talos_store::migration::ensure_worker_file_catalog(&mut tx).await?;
    tx.commit().await.map_err(database_error)?;
    if !cleanup::exists(source)? {
        for path in cleanup::source_files(source) {
            if cleanup::exists(&path)? {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Missing legacy file catalog with remaining SQLite sidecars.",
                ));
            }
        }
        return Ok(());
    }
    sqlx::query("ATTACH DATABASE ? AS prior")
        .bind(
            source
                .to_str()
                .ok_or_else(|| TalosError::internal("Invalid file catalog path."))?,
        )
        .execute(&mut *db)
        .await
        .map_err(database_error)?;
    copy(db).await?;
    cleanup::detach_checkpointed(db).await?;
    cleanup::remove_source(source).await
}

// A crash after commit leaves both catalogs. Only an identical file and its
// complete tag set can be recognized as already imported.
pub(super) async fn copy(db: &mut SqliteConnection) -> TalosResult<()> {
    let mut tx = db.begin().await.map_err(database_error)?;
    let changed: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT * FROM prior.file_tags WHERE file_id IN (SELECT file_id FROM main.files)
                       EXCEPT SELECT * FROM main.file_tags)
             OR EXISTS(SELECT * FROM main.file_tags WHERE file_id IN (SELECT file_id FROM prior.files)
                       EXCEPT SELECT * FROM prior.file_tags)",
    ).fetch_one(&mut *tx).await.map_err(database_error)?;
    if changed {
        return Err(conflict());
    }
    sqlx::Executor::execute(
        &mut *tx,
        "INSERT INTO main.files(file_id,owner_user_id,project_id,storage_id,object_key,
        original_filename,mime_type,size_bytes,status,metadata_json,created_at,updated_at)
        SELECT * FROM prior.files WHERE true ON CONFLICT DO NOTHING;
        INSERT INTO main.file_tags SELECT * FROM prior.file_tags
        WHERE file_id IN (SELECT file_id FROM main.files) ON CONFLICT DO NOTHING;",
    )
    .await
    .map_err(database_error)?;
    let missing: bool = sqlx::query_scalar(
        "SELECT EXISTS(SELECT * FROM prior.files EXCEPT
            SELECT file_id,owner_user_id,project_id,storage_id,object_key,original_filename,
                   mime_type,size_bytes,status,metadata_json,created_at,updated_at
            FROM main.files WHERE storage_peer_id IS NULL)
         OR EXISTS(SELECT * FROM prior.file_tags EXCEPT SELECT * FROM main.file_tags)",
    )
    .fetch_one(&mut *tx)
    .await
    .map_err(database_error)?;
    if missing {
        return Err(conflict());
    }
    tx.commit().await.map_err(database_error)
}

fn conflict() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Conflicting Worker file metadata or tags. The original catalog was retained.",
    )
}
