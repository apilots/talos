//! The owning SQLite database is the single visibility boundary for a publication.
mod list;
mod target;
#[cfg(test)]
mod tests;

use super::{database_error, SqliteExecutionStore};
use crate::{
    file::{FileReadyUpdate, FileRecord, SqliteFileStore},
    sqlite_helpers::{decode_json, encode_json, SqliteRowExt},
};
use agent_protocol::managed_files::{ArtifactDestination, ArtifactSubmission};
use sqlx::{sqlite::SqliteRow, SqliteConnection};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{ArtifactPublishRequest, ArtifactPublishResponse, ArtifactPublishStatus};

pub enum PublicationStart {
    Upload,
    InProgress(String),
    Replay {
        result: ArtifactPublishResponse,
        digest: Vec<u8>,
    },
}

fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceNotFound,
        "Artifact destination unavailable.",
    )
}

async fn prior(
    db: &mut SqliteConnection,
    caller: &str,
    key: &str,
) -> TalosResult<Option<SqliteRow>> {
    sqlx::query(
        "SELECT
             p.request_json,p.destination_json,p.attempt_file_id,p.digest,p.artifact_id,r.file_id
             FROM artifact_publications p
             LEFT JOIN artifact_revisions r ON r.artifact_id=p.artifact_id AND
             r.revision=1 AND r.deleted_at IS NULL
             WHERE p.caller=? AND p.request_id=?",
    )
    .bind(caller)
    .bind(key)
    .fetch_optional(db)
    .await
    .map_err(database_error)
}

fn result(
    submission: &ArtifactSubmission,
    artifact_id: String,
    file_id: String,
) -> ArtifactPublishResponse {
    ArtifactPublishResponse {
        status: ArtifactPublishStatus::Published,
        client_request_id: submission.request.client_request_id.clone(),
        session_id: submission.destination.session_id.clone(),
        artifact_id,
        revision: 1,
        file_id,
    }
}

impl SqliteExecutionStore {
    pub async fn reserve_artifact(
        &self,
        submission: &ArtifactSubmission,
        record: &FileRecord,
    ) -> TalosResult<PublicationStart> {
        self.storage
            .with_write_tx(async |tx| reserve(tx, submission, record).await)
            .await
    }

    pub async fn commit_artifact(
        &self,
        submission: &ArtifactSubmission,
        update: FileReadyUpdate,
        digest: &[u8],
    ) -> TalosResult<ArtifactPublishResponse> {
        self.storage
            .with_write_tx(async |tx| commit(tx, submission, update, digest).await)
            .await
    }
}

async fn reserve(
    tx: &mut talos_storage::SqliteWriteTransaction,
    submission: &ArtifactSubmission,
    record: &FileRecord,
) -> TalosResult<PublicationStart> {
    let request = encode_json(&submission.request, "publication request")?;
    let destination = encode_json(&submission.destination, "publication destination")?;
    let key = &submission.request.client_request_id;
    if record.owner_user_id != submission.destination.owner || record.project_id.is_some() {
        return Err(unavailable());
    }

    if let Some(row) = prior(tx, &submission.caller, key).await? {
        // Authorize the pinned Session before comparing the supplied reference.
        let pinned = target::pinned_destination(tx, &submission.caller, &row).await?;
        if pinned != submission.destination || row.col::<String>("request_json")? != request {
            return Err(TalosError::new(
                ErrorCode::IdempotencyConflict,
                "Publication request ID already used.",
            ));
        }
        if let Some(id) = row.col::<Option<String>>("artifact_id")? {
            let file_id = row
                .col::<Option<String>>("file_id")?
                .ok_or_else(unavailable)?;
            return Ok(PublicationStart::Replay {
                result: result(submission, id, file_id),
                digest: row.col("digest")?,
            });
        }
        if let Some(id) = row.col::<Option<String>>("attempt_file_id")? {
            return Ok(PublicationStart::InProgress(id));
        }
    }
    // Fresh attempts must also match the current native binding, if supplied.
    target::verify(tx, submission).await?;
    SqliteFileStore::insert_file(tx, record).await?;
    sqlx::query(
        "INSERT INTO
             artifact_publications(caller,request_id,request_json,destination_json,attempt_file_id)
             VALUES(?,?,?,?,?) ON CONFLICT(caller,request_id) DO UPDATE SET
             attempt_file_id=excluded.attempt_file_id",
    )
    .bind(&submission.caller)
    .bind(key)
    .bind(request)
    .bind(destination)
    .bind(&record.file_id)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?;
    Ok(PublicationStart::Upload)
}

async fn commit(
    tx: &mut talos_storage::SqliteWriteTransaction,
    submission: &ArtifactSubmission,
    update: FileReadyUpdate,
    digest: &[u8],
) -> TalosResult<ArtifactPublishResponse> {
    let dest = &submission.destination;
    let artifact_id = uuid::Uuid::now_v7().to_string();

    target::verify(tx, submission).await?;
    let size = i64::try_from(update.size_bytes)
        .map_err(|_| TalosError::new(ErrorCode::UploadTooLarge, "File too large."))?;
    let count = sqlx::query(
        "UPDATE files SET status='ready',mime_type=?,size_bytes=?,updated_at=?
             WHERE file_id=? AND owner_user_id=? AND status='uploading' AND project_id
             IS NULL",
    )
    .bind(&update.mime_type)
    .bind(size)
    .bind(update.updated_at)
    .bind(&update.file_id)
    .bind(&dest.owner)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?;
    if count.rows_affected() != 1 {
        return Err(unavailable());
    }
    sqlx::query("INSERT INTO
             artifacts(artifact_id,owner_user_id,session_id,generation,project_id,agent_id,title,delivery_group)
             VALUES(?,?,?,?,?,?,?,?)")
 .bind(&artifact_id).bind(&dest.owner).bind(&dest.session_id).bind(dest.generation).bind(&dest.project_id)
 .bind(&dest.agent_id).bind(&submission.request.title).bind(&submission.request.delivery_group).execute(&mut **tx).await.map_err(database_error)?;
    let sequence = sqlx::query(
        "INSERT INTO
             artifact_revisions(artifact_id,revision,owner_user_id,file_id,created_at)
             VALUES(?,1,?,?,?)",
    )
    .bind(&artifact_id)
    .bind(&dest.owner)
    .bind(&update.file_id)
    .bind(update.updated_at)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?
    .last_insert_rowid();
    sqlx::query(
        "INSERT INTO
             artifact_outputs(owner_user_id,session_id,generation,publication)
             VALUES(?,?,?,?)",
    )
    .bind(&dest.owner)
    .bind(&dest.session_id)
    .bind(dest.generation)
    .bind(sequence)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?;
    let count = sqlx::query(
        "UPDATE artifact_publications SET
             attempt_file_id=NULL,digest=?,artifact_id=?
             WHERE caller=? AND request_id=? AND attempt_file_id=? AND artifact_id IS
             NULL",
    )
    .bind(digest)
    .bind(&artifact_id)
    .bind(&submission.caller)
    .bind(&submission.request.client_request_id)
    .bind(&update.file_id)
    .execute(&mut **tx)
    .await
    .map_err(database_error)?;
    if count.rows_affected() != 1 {
        return Err(unavailable());
    }
    Ok(result(submission, artifact_id, update.file_id))
}
