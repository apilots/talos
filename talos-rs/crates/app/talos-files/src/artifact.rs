use agent_protocol::managed_files::ArtifactSubmission;
use futures_util::StreamExt;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::{
    file::{FileOwnerKey, FileReadyUpdate, FileStatus},
    PublicationStart, SqliteExecutionStore,
};
use talos_types::{
    ArtifactListRequest, ArtifactListResponse, ArtifactPublishResponse, ArtifactStatus, FileScope,
    FileUploadRequest,
};

use super::{service::file_info, FileByteStream, FileService};

impl FileService {
    fn artifact_store(&self) -> TalosResult<&SqliteExecutionStore> {
        self.history.get().map(AsRef::as_ref).ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Session Artifacts unavailable.",
            )
        })
    }

    pub async fn publish_artifact(
        &self,
        actor: &Actor,
        submission: ArtifactSubmission,
        body: FileByteStream,
    ) -> TalosResult<ArtifactPublishResponse> {
        if actor.user_id != submission.destination.owner {
            return Err(TalosError::authorization_denied());
        }
        let store = self.artifact_store()?;
        let record = self.allocate(
            actor,
            FileUploadRequest {
                filename: submission.request.filename.clone(),
                scope: FileScope::Personal,
                tags: vec![],
                metadata: Default::default(),
            },
        )?;
        let _guard = self
            .try_guard_upload(&record.file_id)?
            .ok_or_else(|| TalosError::internal("New File ID in use."))?;
        let mut start = store.reserve_artifact(&submission, &record).await?;
        if let PublicationStart::InProgress(ref id) = start {
            // A dropped request can leave a private attempt until restart. Acquire
            // its upload lock before checking that cleanup still owns the object.
            let _previous = self.try_guard_upload(id)?.ok_or_else(in_progress)?;
            let key = FileOwnerKey {
                file_id: id.clone(),
                owner_user_id: actor.user_id.clone(),
            };
            if let Some(file) = self.store.get_file_for_owner(&key).await? {
                if file.status == FileStatus::Uploading {
                    self.cleanup_upload(&file, None).await?;
                }
            }
            start = store.reserve_artifact(&submission, &record).await?;
        }
        match start {
            PublicationStart::InProgress(_) => return Err(in_progress()),
            PublicationStart::Replay { result, digest } => {
                self.verify_replay(body, &digest).await?;
                // The body may have taken time to arrive. Reauthorize against current records.
                match store.reserve_artifact(&submission, &record).await? {
                    PublicationStart::Replay {
                        result: current, ..
                    } if current == result => return Ok(result),
                    _ => return Err(TalosError::authorization_denied()),
                }
            }
            PublicationStart::Upload => {}
        }
        let mut hash = Sha256::new();
        let (mime_type, size_bytes) = self.write_object(&record, body, Some(&mut hash)).await?;
        let ready = FileReadyUpdate {
            file_id: record.file_id.clone(),
            mime_type,
            size_bytes,
            updated_at: chrono::Utc::now().timestamp(),
        };
        let result = store
            .commit_artifact(&submission, ready, &hash.finalize())
            .await;
        if result.is_err() {
            // An uncertain commit may have succeeded. Only discard an attempt still private.
            let key = FileOwnerKey {
                file_id: record.file_id.clone(),
                owner_user_id: actor.user_id.clone(),
            };
            if self
                .store
                .get_file_for_owner(&key)
                .await?
                .is_some_and(|f| f.status == FileStatus::Uploading)
            {
                self.cleanup_upload(&record, None).await?;
            }
        }
        result
    }

    async fn verify_replay(&self, mut body: FileByteStream, expected: &[u8]) -> TalosResult<()> {
        let mut hash = Sha256::new();
        let mut remaining = self.limits.max_upload_bytes;
        while let Some(chunk) = body.next().await {
            let bytes =
                chunk.map_err(|e| TalosError::internal_with_source("Read Artifact replay.", e))?;
            remaining = remaining
                .checked_sub(bytes.len() as u64)
                .ok_or_else(|| TalosError::new(ErrorCode::UploadTooLarge, "File too large."))?;
            hash.update(&bytes);
        }
        if hash.finalize()[..] != *expected {
            return Err(TalosError::new(
                ErrorCode::IdempotencyConflict,
                "Publication body changed.",
            ));
        }
        Ok(())
    }

    pub async fn list_artifacts(
        &self,
        actor: &Actor,
        request: ArtifactListRequest,
    ) -> TalosResult<ArtifactListResponse> {
        let (mut page, ids) = self
            .artifact_store()?
            .artifact_page(&actor.user_id, &request)
            .await?;
        let mut files = self
            .store
            .get_files_for_owner(&actor.user_id, &ids)
            .await?
            .into_iter()
            .filter(|f| f.status == FileStatus::Ready && f.project_id.is_none())
            .map(|f| (f.file_id.clone(), f))
            .collect::<HashMap<_, _>>();
        let saved = page
            .data
            .iter_mut()
            .filter(|item| item.status == ArtifactStatus::Saved);
        for (entry, id) in saved.zip(ids) {
            if let Some(file) = files.remove(&id) {
                entry.file = Some(file_info(file)?);
            } else {
                entry.status = ArtifactStatus::Deleted;
            }
        }
        if request.session_id.is_none() {
            page.data
                .retain(|entry| entry.status == ArtifactStatus::Saved);
        }
        Ok(page)
    }
}

fn in_progress() -> TalosError {
    TalosError::new(
        ErrorCode::Conflict,
        "Upload in progress. Retry with the same request ID.",
    )
}
