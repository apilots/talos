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
        let owner = &scope.owner_user_id;
        let context = agent_protocol::WorkerEnvironmentContext {
            user_id: owner.clone(),
            username: None,
            workspace_id: None,
        };
        let mut workers = std::collections::HashMap::new();
        let mut remaining = self.limits.max_turn_file_bytes;
        let mut resolved = Vec::with_capacity(ids.len());
        for id in ids {
            let node = self
                .routes
                .as_ref()
                .ok_or_else(unavailable)?
                .owner(owner, id)
                .await?
                .filter(|node| node != source_node_id)
                .ok_or_else(|| TalosError::new(ErrorCode::ResourceNotFound, "File unavailable."))?;
            if node == "embedded" {
                // Only an existing owner-scoped record can reach the local reader.
                let item =
                    AttachmentReader::read(self.embedded()?, scope, std::slice::from_ref(id))
                        .await?
                        .pop()
                        .ok_or_else(unavailable)?;
                remaining = remaining
                    .checked_sub(item.size_bytes)
                    .ok_or_else(limit_error)?;
                resolved.push(item);
                continue;
            }
            // A Worker lease authenticates an account, not an HTTP role. Dispatch
            // rechecks verified Cloud eligibility and retains the lifecycle guard.
            if !workers.contains_key(&node) {
                self.nodes
                    .ensure_execution_node_type(&node, owner, NodeType::Managed)
                    .await?;
                let admission = self.nodes.acquire_managed_dispatch(owner, &node).await?;
                let worker = self
                    .access
                    .coordinator()
                    .worker_environment(&node, owner)
                    .await?;
                workers.insert(
                    node.clone(),
                    RemoteFiles {
                        worker,
                        _admission: admission,
                    },
                );
            }
            let worker = workers.get(&node).ok_or_else(unavailable)?;
            let file = worker
                .read_file(
                    context.clone(),
                    FileReadRequest {
                        file_id: id.clone(),
                    },
                )
                .await?;
            if file.file_id != *id
                || matches!(&file.scope, FileScope::Project{project_id} if Some(project_id)!=scope.project_id.as_ref())
            {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "File unavailable.",
                ));
            }
            remaining = remaining
                .checked_sub(file.size_bytes)
                .ok_or_else(limit_error)?;
            let content = self.remote_content(&**worker, context.clone(), id).await?;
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
