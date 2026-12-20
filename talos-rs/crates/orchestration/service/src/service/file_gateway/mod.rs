//! Route authorized file operations to the owning Manager. This layer has no
//! storage configuration, object keys, or filesystem access.
use crate::access::{worker_environment_context as context, ResourceAccessService};
use crate::{Actor, FileByteStream, FileContent};
use agent_protocol::{managed_files::*, WorkerEnvironment};
use std::{ops::Range, sync::Arc};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;

#[derive(Clone)]
pub struct FileGateway {
    pub(super) limits: talos_config::FileStorageLimits,
    pub(super) access: ResourceAccessService,
    pub(super) nodes: crate::ProductNodeAccess,
}

struct WorkerFiles {
    worker: Arc<dyn WorkerEnvironment>,
    _admission: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
}

impl std::ops::Deref for WorkerFiles {
    type Target = dyn WorkerEnvironment;
    fn deref(&self) -> &Self::Target {
        self.worker.as_ref()
    }
}

impl FileGateway {
    pub fn limits(&self) -> &talos_config::FileStorageLimits {
        &self.limits
    }

    pub(in crate::service) fn selected(actor: &Actor) -> &str {
        actor.selected_computer.as_deref().unwrap_or("embedded")
    }

    async fn destination(
        &self,
        actor: &Actor,
        scope: Option<&FileScope>,
        session_id: Option<&str>,
    ) -> TalosResult<String> {
        let project = match scope {
            Some(FileScope::Project { project_id }) => Some(
                self.access
                    .get_project(actor, project_id)
                    .await?
                    .execution_node_id,
            ),
            _ => None,
        };
        if let Some(id) = session_id {
            let session = self.access.load_history_session(actor, id).await?;
            if project.is_some_and(|node| node != session.execution_node_id) {
                return Err(TalosError::new(
                    ErrorCode::ResourceNotFound,
                    "Session unavailable.",
                ));
            }
            return Ok(session.execution_node_id);
        }
        Ok(project.unwrap_or_else(|| Self::selected(actor).to_owned()))
    }

    async fn worker(&self, actor: &Actor, node: &str) -> TalosResult<WorkerFiles> {
        self.access.ensure_worker_access(actor, node).await?;
        let admission = self.nodes.acquire_managed_worker(actor, node).await?;
        let worker = self
            .access
            .coordinator()
            .worker_environment(node, &actor.user_id)
            .await?;
        Ok(WorkerFiles {
            worker,
            _admission: admission,
        })
    }

    pub async fn upload(
        &self,
        actor: &Actor,
        request: FileUploadRequest,
        body: FileByteStream,
    ) -> TalosResult<FileUploadResponse> {
        let node = self.destination(actor, Some(&request.scope), None).await?;
        self.worker(actor, &node)
            .await?
            .upload_file_stream(context(actor), request, body)
            .await
    }

    pub async fn list(
        &self,
        actor: &Actor,
        request: FileListRequest,
    ) -> TalosResult<FileListResponse> {
        let node = self
            .destination(actor, request.scope.as_ref(), request.session_id.as_deref())
            .await?;
        self.worker(actor, &node)
            .await?
            .list_files(context(actor), ManagedFileQuery { request })
            .await
    }

    pub async fn read(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<FileReadResponse> {
        let id = request.file_id.clone();
        let file = self
            .worker(actor, Self::selected(actor))
            .await?
            .read_file(context(actor), request)
            .await?;
        if file.file_id != id {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "The file's Computer is unavailable.",
            ));
        }
        Ok(FileReadResponse { file })
    }

    pub async fn update(
        &self,
        actor: &Actor,
        request: FileUpdateRequest,
    ) -> TalosResult<FileUpdateResponse> {
        Ok(FileUpdateResponse {
            file: self
                .worker(actor, Self::selected(actor))
                .await?
                .update_file(context(actor), request)
                .await?,
        })
    }

    pub async fn delete(
        &self,
        actor: &Actor,
        request: FileDeleteRequest,
    ) -> TalosResult<FileDeleteResponse> {
        self.worker(actor, Self::selected(actor))
            .await?
            .delete_file(context(actor), request)
            .await
    }

    pub async fn ensure_project_has_no_files(
        &self,
        actor: &Actor,
        project_id: &str,
    ) -> TalosResult<()> {
        let project = self.access.ensure_project_access(actor, project_id).await?;
        self.worker(actor, &project.execution_node_id)
            .await?
            .check_project_files(
                context(actor),
                ManagedFileProject {
                    project_id: project_id.to_owned(),
                },
            )
            .await
    }

    pub async fn read_preview_range(
        &self,
        actor: &Actor,
        id: &str,
        range: Range<u64>,
    ) -> TalosResult<FileContent> {
        let worker = self.worker(actor, Self::selected(actor)).await?;
        read_range(&*worker, context(actor), id, range, false).await
    }

    pub async fn read_content(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<FileContent> {
        self.worker(actor, Self::selected(actor))
            .await?
            .read_file_content(
                context(actor),
                request,
                self.limits
                    .max_turn_file_bytes
                    .min(self.limits.max_upload_bytes),
            )
            .await
    }
}
