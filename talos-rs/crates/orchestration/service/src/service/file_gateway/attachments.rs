//! Cross-machine requests must never bounce back to the requesting Worker.
use super::*;
use agent_protocol::{AgentFuture, AttachmentReader, ResolvedAttachment, TurnFileScope};
use std::collections::HashSet;

pub(super) fn limit_error() -> TalosError {
    TalosError::new(
        ErrorCode::AttachmentLimitExceeded,
        "Turn files exceed the byte limit.",
    )
}

impl FileGateway {
    pub async fn read_attachments_from(
        &self,
        source_node_id: &str,
        scope: &TurnFileScope,
        ids: &[String],
    ) -> TalosResult<Vec<ResolvedAttachment>> {
        if ids.len() > self.limits.max_files_per_turn {
            return Err(TalosError::localized(
                talos_error::ErrorLocalization::AttachmentCountExceeded {
                    limit: self.limits.max_files_per_turn as u64,
                    actual: ids.len() as u64,
                },
            ));
        }
        let mut unique = HashSet::new();
        if ids
            .iter()
            .any(|id| id.trim().is_empty() || !unique.insert(id))
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "File IDs must be non-empty and unique.",
            ));
        }
        let actor = Actor::regular(&scope.owner_user_id);
        let mut pending = Vec::new();
        let mut remaining = self.limits.max_turn_file_bytes;
        for id in ids {
            let node = self.owner_except(&actor, id, Some(source_node_id)).await?;
            let file = self.read_at(&actor, &node, id).await?;
            if matches!(&file.scope,FileScope::Project{project_id} if Some(project_id)!=scope.project_id.as_ref())
            {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "File unavailable.",
                ));
            }
            remaining = remaining
                .checked_sub(file.size_bytes)
                .ok_or_else(limit_error)?;
            pending.push((node, file));
        }
        let mut resolved = Vec::with_capacity(ids.len());
        for (node, file) in pending {
            let content = self
                .content_at(
                    &actor,
                    &node,
                    FileReadRequest {
                        file_id: file.file_id.clone(),
                    },
                )
                .await?;
            if content.file != file {
                return Err(unavailable());
            }
            resolved.push(ResolvedAttachment {
                file_id: file.file_id,
                filename: file.original_filename,
                media_type: file.mime_type,
                size_bytes: file.size_bytes,
                bytes: content.bytes,
            });
        }
        Ok(resolved)
    }
}

impl AttachmentReader for FileGateway {
    fn read_from<'a>(
        &'a self,
        source_node_id: &'a str,
        scope: &'a TurnFileScope,
        ids: &'a [String],
    ) -> AgentFuture<'a, TalosResult<Vec<ResolvedAttachment>>> {
        Box::pin(self.read_attachments_from(source_node_id, scope, ids))
    }
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        ids: &'a [String],
    ) -> AgentFuture<'a, TalosResult<Vec<ResolvedAttachment>>> {
        Box::pin(self.read_attachments_from("embedded", scope, ids))
    }
}
