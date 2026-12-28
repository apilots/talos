//! Route authorized file operations to the owning Manager. This layer has no
//! storage configuration, object keys, or filesystem access.
use crate::access::{environment_context as context, ResourceAccessService};
use crate::{Actor, FileByteStream, FileContent};
use agent_protocol::{managed_files::*, NodeEnvironment};
use std::{ops::Range, sync::Arc};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;

#[derive(Clone)]
pub struct FileGateway {
    pub(super) limits: talos_config::FileStorageLimits,
    pub(super) access: ResourceAccessService,
}

impl FileGateway {
    pub(crate) fn new(
        limits: talos_config::FileStorageLimits,
        access: ResourceAccessService,
    ) -> Self {
        Self { limits, access }
    }

    pub(crate) fn set_runtime_policy(&mut self, policy: talos_types::RuntimePolicy) {
        self.access.set_runtime_policy(policy);
    }

    pub fn limits(&self) -> &talos_config::FileStorageLimits {
        &self.limits
    }

    pub(crate) fn selected(actor: &Actor) -> &str {
        actor
            .selected_computer
            .as_deref()
            .unwrap_or(LOCAL_COMPUTER_ID)
    }

    async fn destination(
        &self,
        actor: &Actor,
        scope: Option<&FileScope>,
        session_id: Option<&str>,
    ) -> TalosResult<String> {
        let has_project = match scope {
            Some(FileScope::Project { project_id }) => {
                self.access.ensure_project_access(actor, project_id).await?;
                true
            }
            _ => false,
        };
        if let Some(id) = session_id {
            let _session = self.access.load_history_session(actor, id).await?;
            return Ok(LOCAL_COMPUTER_ID.to_owned());
        }
        if has_project {
            return Ok(LOCAL_COMPUTER_ID.to_owned());
        }
        Ok(Self::selected(actor).to_owned())
    }

    async fn environment(
        &self,
        actor: &Actor,
        node: &str,
    ) -> TalosResult<Arc<dyn NodeEnvironment>> {
        self.access.local_environment(actor, node).await
    }

    pub async fn upload(
        &self,
        actor: &Actor,
        request: FileUploadRequest,
        body: FileByteStream,
    ) -> TalosResult<FileUploadResponse> {
        let node = self.destination(actor, Some(&request.scope), None).await?;
        self.environment(actor, &node)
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
        self.environment(actor, &node)
            .await?
            .list_files(
                context(actor),
                ManagedFileQuery {
                    request,
                    remote: actor.request_origin.is_remote(),
                },
            )
            .await
    }

    pub async fn read(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<FileReadResponse> {
        let id = request.file_id.clone();
        let file = self
            .environment(actor, Self::selected(actor))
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
                .environment(actor, Self::selected(actor))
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
        self.environment(actor, Self::selected(actor))
            .await?
            .delete_file(context(actor), request)
            .await
    }

    pub async fn read_preview_range(
        &self,
        actor: &Actor,
        id: &str,
        range: Range<u64>,
    ) -> TalosResult<FileContent> {
        let environment = self.environment(actor, Self::selected(actor)).await?;
        read_range(&*environment, context(actor), id, range, false).await
    }

    pub async fn read_content(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<FileContent> {
        self.environment(actor, Self::selected(actor))
            .await?
            .read_file_content(context(actor), request, self.limits.max_upload_bytes)
            .await
    }
}
