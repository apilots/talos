use futures_util::StreamExt;
use opendal::Writer;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::file::{FileReadyUpdate, FileRecord, FileStatus};
use talos_types::{FileUploadRequest, FileUploadResponse};

use talos_auth::Actor;

use super::{
    service::{file_info, opendal_error},
    validation, FileByteStream, FileService,
};

// File IDs are unique and never reused. Once the writer or cleaner finishes,
// the next opener can discard the marker.
pub(super) struct UploadGuard {
    _lock: talos_fs::FileLock,
    path: std::path::PathBuf,
}

impl Drop for UploadGuard {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

impl FileService {
    pub(super) fn try_guard_upload(&self, file_id: &str) -> TalosResult<Option<UploadGuard>> {
        use sha2::{Digest, Sha256};
        use talos_fs::FileSystem;
        let path = self
            .upload_dir
            .join(format!("{:x}", Sha256::digest(file_id)));
        Ok(talos_fs::std_fs()
            .try_file_lock(&path)?
            .map(|lock| UploadGuard { _lock: lock, path }))
    }

    pub async fn upload(
        &self,
        actor: &Actor,
        request: FileUploadRequest,
        body: FileByteStream,
    ) -> TalosResult<FileUploadResponse> {
        let record = self.allocate(actor, request)?;
        let file_id = record.file_id.clone();
        let _upload = self
            .try_guard_upload(&file_id)?
            .ok_or_else(|| TalosError::internal("New file ID is already in use."))?;
        self.store.create_file(record.clone()).await?;

        let (mime_type, size_bytes) = self.write_object(&record, body, None).await?;
        let ready_at = chrono::Utc::now().timestamp();
        match self
            .store
            .mark_ready(FileReadyUpdate {
                file_id: file_id.clone(),
                mime_type: mime_type.clone(),
                size_bytes,
                updated_at: ready_at,
            })
            .await
        {
            Ok(true) => {}
            Ok(false) => {
                return self
                    .fail_upload(
                        &record,
                        None,
                        TalosError::internal(
                            "mark file ready returned no row for; technical details were withheld.",
                        )
                        .context(format!("mark file ready returned no row for {file_id}")),
                    )
                    .await
            }
            Err(error) => return self.fail_upload(&record, None, error).await,
        }
        let record = FileRecord {
            mime_type: Some(mime_type),
            size_bytes: Some(size_bytes),
            status: FileStatus::Ready,
            updated_at: ready_at,
            ..record
        };
        Ok(FileUploadResponse {
            file: file_info(record)?,
        })
    }

    pub(super) fn allocate(
        &self,
        actor: &Actor,
        request: FileUploadRequest,
    ) -> TalosResult<FileRecord> {
        let original_filename = validation::filename(request.filename, &self.limits)?;
        let tags = validation::tags(request.tags, &self.limits)?;
        validation::metadata(&request.metadata, &self.limits)?;
        let file_id = uuid::Uuid::now_v7().to_string();
        let object_key = format!(
            "{file_id}/content{}",
            validation::normalized_suffix(&original_filename)
        );
        let now = chrono::Utc::now().timestamp();
        let record = FileRecord {
            file_id: file_id.clone(),
            owner_user_id: actor.user_id.clone(),
            project_id: match request.scope {
                talos_types::FileScope::Personal => None,
                talos_types::FileScope::Project { project_id } => Some(project_id),
            },
            storage_id: self.default_storage_id.clone(),
            object_key,
            original_filename,
            mime_type: None,
            size_bytes: None,
            status: FileStatus::Uploading,
            tags,
            metadata: request.metadata,
            created_at: now,
            updated_at: now,
        };
        Ok(record)
    }

    pub(super) async fn write_object(
        &self,
        record: &FileRecord,
        mut body: FileByteStream,
        mut digest: Option<&mut sha2::Sha256>,
    ) -> TalosResult<(String, u64)> {
        let mut media_type_validator =
            validation::MediaTypeValidator::new(&record.original_filename);
        let operator = self.operator(&record.storage_id)?;
        let mut writer = match operator.writer(&record.object_key).await {
            Ok(writer) => writer,
            Err(error) => {
                return self
                    .fail_upload(record, None, opendal_error("create file writer", error))
                    .await
            }
        };
        let mut size_bytes = 0_u64;
        while let Some(chunk) = body.next().await {
            let chunk = match chunk {
                Ok(chunk) => chunk,
                Err(error) => {
                    return self
                        .fail_upload(
                            record,
                            Some(&mut writer),
                            TalosError::internal_with_source(
                                "read file upload body; technical details were withheld.",
                                error,
                            ),
                        )
                        .await
                }
            };
            let Some(next_size) = size_bytes.checked_add(chunk.len() as u64) else {
                return self
                    .fail_upload(
                        record,
                        Some(&mut writer),
                        TalosError::new(ErrorCode::UploadTooLarge, "file upload size overflow"),
                    )
                    .await;
            };
            size_bytes = next_size;
            if size_bytes > self.limits.max_upload_bytes {
                return self
                    .fail_upload(
                        record,
                        Some(&mut writer),
                        TalosError::new(
                            ErrorCode::UploadTooLarge,
                            format!("file upload exceeds {} bytes", self.limits.max_upload_bytes),
                        ),
                    )
                    .await;
            }
            media_type_validator.observe(&chunk);
            if let Some(hash) = digest.as_deref_mut() {
                sha2::Digest::update(hash, &chunk);
            }
            if let Err(error) = writer.write(chunk).await {
                return self
                    .fail_upload(
                        record,
                        Some(&mut writer),
                        opendal_error("write file object", error),
                    )
                    .await;
            }
        }

        let mime_type = match media_type_validator.detected_mime_type() {
            Some(mime_type) if self.allowed_mime_types.contains(&mime_type) => mime_type,
            detected => {
                let message = detected
                    .map(|mime_type| format!("unsupported detected MIME type: {mime_type}"))
                    .unwrap_or_else(|| "file MIME type could not be detected".to_string());
                return self
                    .fail_upload(
                        record,
                        Some(&mut writer),
                        TalosError::new(ErrorCode::UnsupportedMediaType, message),
                    )
                    .await;
            }
        };
        if let Err(error) = writer.close().await {
            return self
                .fail_upload(
                    record,
                    Some(&mut writer),
                    opendal_error("close file object", error),
                )
                .await;
        }
        Ok((mime_type, size_bytes))
    }

    async fn fail_upload<T>(
        &self,
        record: &FileRecord,
        writer: Option<&mut Writer>,
        upload_error: TalosError,
    ) -> TalosResult<T> {
        if let Err(cleanup_error) = self.cleanup_upload(record, writer).await {
            return Err(TalosError::internal(
                "File upload failed; cleanup failed; technical details were withheld.",
            )
            .context(format!(
                "file upload failed: {upload_error}; cleanup failed: {cleanup_error}"
            )));
        }
        Err(upload_error)
    }

    pub(super) async fn cleanup_upload(
        &self,
        record: &FileRecord,
        writer: Option<&mut Writer>,
    ) -> TalosResult<()> {
        let mut cleanup_error = None;
        if let Some(writer) = writer {
            if let Err(error) = writer.abort().await {
                // The filesystem backend without atomic writes does not implement
                // abort; deleting the object below is its supported cleanup path.
                if error.kind() != opendal::ErrorKind::Unsupported {
                    cleanup_error = Some(opendal_error("abort failed file writer", error));
                }
            }
        }
        if let Err(error) = self
            .operator(&record.storage_id)?
            .delete(&record.object_key)
            .await
        {
            if cleanup_error.is_none() {
                cleanup_error = Some(opendal_error("delete failed file object", error));
            }
        }
        if let Some(error) = cleanup_error {
            return Err(error);
        }
        self.store.delete_file_record(&record.file_id).await?;
        Ok(())
    }
}
