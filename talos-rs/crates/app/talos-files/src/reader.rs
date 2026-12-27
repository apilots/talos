use std::collections::{HashMap, HashSet};
use std::future::Future;
use std::pin::Pin;

use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_store::file::{FileRecord, FileStatus};

use super::{
    service::{file_not_found, opendal_error},
    FileService,
};

impl AttachmentReader for FileService {
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        file_ids: &'a [String],
    ) -> Pin<Box<dyn Future<Output = TalosResult<Vec<ResolvedAttachment>>> + Send + 'a>> {
        Box::pin(self.read_attachments(scope, file_ids))
    }
}

impl FileService {
    /// Reads one ready actor-owned file up to the configured download ceiling.
    pub async fn read_content(
        &self,
        actor: &talos_auth::Actor,
        request: talos_types::FileReadRequest,
        max_bytes: u64,
    ) -> TalosResult<super::FileContent> {
        let record = self.ready_file(actor, &request.file_id).await?;
        let file = super::service::file_info(record.clone())?;
        if file.size_bytes > max_bytes.min(self.limits.max_upload_bytes) {
            return Err(attachment_limit_error(
                "File exceeds the download byte limit.".into(),
            ));
        }
        let size = self.stored_size(&record).await?;
        let resolved = self.read_attachment(record, size).await?;
        Ok(super::FileContent {
            file,
            bytes: resolved.bytes,
        })
    }

    /// Range reads for the unified preview transport; authorization stays here.
    pub async fn read_preview_range(
        &self,
        actor: &talos_auth::Actor,
        file_id: &str,
        range: std::ops::Range<u64>,
    ) -> TalosResult<super::FileContent> {
        if range.end.saturating_sub(range.start)
            > u64::from(talos_types::FILE_PREVIEW_MAX_READ_BYTES)
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Preview reads are limited to one MiB per request.",
            ));
        }
        let record = self.ready_file(actor, file_id).await?;
        let info = super::service::file_info(record.clone())?;
        let end = range.end.min(info.size_bytes);
        let start = range.start.min(end);
        let bytes = if start == end {
            bytes::Bytes::new()
        } else {
            self.operator(&record.storage_id)?
                .read_with(&record.object_key)
                .range(start..end)
                .await
                .map_err(|error| opendal_error("read preview range", error))?
                .to_bytes()
        };
        Ok(super::FileContent { file: info, bytes })
    }

    async fn read_attachments(
        &self,
        scope: &TurnFileScope,
        file_ids: &[String],
    ) -> TalosResult<Vec<ResolvedAttachment>> {
        Self::validate_attachment_ids(&self.limits, file_ids)?;
        if file_ids.is_empty() {
            return Ok(Vec::new());
        }
        let records = self
            .store
            .get_files_for_owner(&scope.owner_user_id, file_ids)
            .await?;
        let mut records = records
            .into_iter()
            .map(|record| (record.file_id.clone(), record))
            .collect::<HashMap<_, _>>();
        let mut total_bytes = 0_u64;
        let mut authorized = Vec::with_capacity(file_ids.len());
        for file_id in file_ids {
            let record = records
                .remove(file_id)
                .ok_or_else(|| file_not_found(file_id))?;
            if !authorized_ready_record(&record, scope) {
                return Err(file_not_found(file_id));
            }
            let actual_size = self
                .check_attachment_size(&record, &mut total_bytes)
                .await?;
            authorized.push((record, actual_size));
        }
        let mut resolved = Vec::with_capacity(file_ids.len());
        for (record, size_bytes) in authorized {
            resolved.push(self.read_attachment(record, size_bytes).await?);
        }
        Ok(resolved)
    }

    async fn check_attachment_size(
        &self,
        record: &FileRecord,
        total_bytes: &mut u64,
    ) -> TalosResult<u64> {
        let actual_size = self.stored_size(record).await?;
        self.count_bytes(actual_size, total_bytes)?;
        Ok(actual_size)
    }

    async fn stored_size(&self, record: &FileRecord) -> TalosResult<u64> {
        let file_id = &record.file_id;
        let expected_size = record.size_bytes.ok_or_else(|| file_not_found(file_id))?;
        let actual_size = self
            .operator(&record.storage_id)?
            .stat(&record.object_key)
            .await
            .map_err(|error| opendal_error("stat file object", error))?
            .content_length();
        if actual_size > self.limits.max_upload_bytes {
            return Err(attachment_limit_error(format!(
                "file {file_id} exceeds the per-file byte limit"
            )));
        }
        if actual_size != expected_size {
            return Err(TalosError::internal(
                "stored file size does not match file metadata",
            ));
        }
        Ok(actual_size)
    }

    fn count_bytes(&self, actual_size: u64, total_bytes: &mut u64) -> TalosResult<()> {
        *total_bytes = total_bytes
            .checked_add(actual_size)
            .ok_or_else(|| attachment_limit_error("file byte count overflow".to_string()))?;
        if *total_bytes > self.limits.max_turn_file_bytes {
            return Err(attachment_limit_error(format!(
                "turn files exceed {} bytes",
                self.limits.max_turn_file_bytes
            )));
        }
        Ok(())
    }

    pub fn validate_attachment_ids(
        limits: &talos_config::FileStorageLimits,
        file_ids: &[String],
    ) -> TalosResult<()> {
        if file_ids.len() > limits.max_files_per_turn {
            return Err(TalosError::localized(
                talos_error::ErrorLocalization::AttachmentCountExceeded {
                    limit: limits.max_files_per_turn as u64,
                    actual: file_ids.len() as u64,
                },
            ));
        }
        let mut unique = HashSet::with_capacity(file_ids.len());
        if file_ids
            .iter()
            .any(|file_id| file_id.trim().is_empty() || !unique.insert(file_id))
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "file ids must be non-empty and unique".to_string(),
            ));
        }
        Ok(())
    }

    async fn read_attachment(
        &self,
        record: FileRecord,
        expected_size: u64,
    ) -> TalosResult<ResolvedAttachment> {
        let media_type = record
            .mime_type
            .clone()
            .ok_or_else(|| file_not_found(&record.file_id))?;
        let bytes = self
            .operator(&record.storage_id)?
            .read(&record.object_key)
            .await
            .map_err(|error| opendal_error("read file object", error))?
            .to_bytes();
        let actual_size = u64::try_from(bytes.len())
            .map_err(|_| attachment_limit_error("file byte count overflow".to_string()))?;
        if actual_size != expected_size {
            return Err(TalosError::internal(
                "stored file size does not match file metadata",
            ));
        }
        Ok(ResolvedAttachment {
            file_id: record.file_id,
            filename: record.original_filename,
            media_type,
            size_bytes: actual_size,
            bytes,
        })
    }
}

fn authorized_ready_record(record: &FileRecord, scope: &TurnFileScope) -> bool {
    record.status == FileStatus::Ready
        && record
            .project_id
            .as_deref()
            .is_none_or(|project_id| scope.project_id.as_deref() == Some(project_id))
}

fn attachment_limit_error(message: String) -> TalosError {
    TalosError::new(ErrorCode::AttachmentLimitExceeded, message)
}
