//! Route authorized file operations to the owning Manager. This layer has no
//! storage configuration, object keys, or filesystem access.
use crate::access::{worker_environment_context as context, ResourceAccessService};
use crate::{Actor, FileByteStream, FileContent, FileService};
use agent_protocol::{managed_files::*, WorkerEnvironment};
use futures_util::StreamExt;
use std::{ops::Range, sync::Arc};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;
mod attachments;
mod routing;

#[derive(Clone)]
pub struct FileGateway {
    pub(super) local: Option<Arc<FileService>>,
    pub(super) limits: talos_config::FileStorageLimits,
    pub(super) access: ResourceAccessService,
    pub(super) nodes: crate::ProductNodeAccess,
    pub(super) routes: Option<Arc<talos_store::file::FileRoutes>>,
}

fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "The file's Computer is unavailable.",
    )
}

struct RemoteFiles {
    worker: Arc<dyn WorkerEnvironment>,
    _admission: Option<tokio::sync::OwnedRwLockReadGuard<()>>,
}

impl std::ops::Deref for RemoteFiles {
    type Target = dyn WorkerEnvironment;
    fn deref(&self) -> &Self::Target {
        self.worker.as_ref()
    }
}

impl FileGateway {
    pub fn limits(&self) -> &talos_config::FileStorageLimits {
        &self.limits
    }
    fn embedded(&self) -> TalosResult<&FileService> {
        self.local.as_deref().ok_or_else(unavailable)
    }
    async fn remote(&self, actor: &Actor, node: &str) -> TalosResult<RemoteFiles> {
        let admission = self.nodes.acquire_managed_worker(actor, node).await?;
        let worker = self.access.worker_environment(actor, node).await?;
        Ok(RemoteFiles {
            worker,
            _admission: admission,
        })
    }

    pub async fn upload(
        &self,
        actor: &Actor,
        request: FileUploadRequest,
        mut body: FileByteStream,
    ) -> TalosResult<FileUploadResponse> {
        let node = self.destination(actor, &request.scope).await?;
        if node == "embedded" {
            return self.embedded()?.upload(actor, request, body).await;
        }
        let worker = self.remote(actor, &node).await?;
        let ticket = worker.begin_file_upload(context(actor), request).await?;
        let mut size = 0u64;
        let transfer: TalosResult<()> = async {
            while let Some(part) = body.next().await {
                let mut part = part
                    .map_err(|e| TalosError::internal_with_source("File upload interrupted.", e))?;
                while !part.is_empty() {
                    let data = part.split_to(part.len().min(FILE_CHUNK_BYTES));
                    let length = data.len() as u64;
                    worker
                        .write_file_chunk(
                            context(actor),
                            ManagedFileChunk {
                                upload_id: ticket.upload_id.clone(),
                                offset: size,
                                data,
                            },
                        )
                        .await?;
                    size += length;
                }
            }
            Ok(())
        }
        .await;
        let finish = worker
            .finish_file_upload(
                context(actor),
                ManagedFileFinish {
                    upload_id: ticket.upload_id,
                    size,
                    abort: transfer.is_err(),
                },
            )
            .await;
        transfer?;
        let file = finish?.file.ok_or_else(unavailable)?;
        self.record(actor, &file.file_id, &node).await?;
        Ok(FileUploadResponse { file })
    }

    pub async fn list(
        &self,
        actor: &Actor,
        request: FileListRequest,
    ) -> TalosResult<FileListResponse> {
        let targets = self.list_targets(actor, &request).await?;
        let single = targets.len() == 1;
        let mut data = Vec::new();
        let mut more = false;
        let limit = FileService::list_limit(&request)?;
        for (node, references) in targets {
            let page = if node == "embedded" {
                let ids = (!references.is_empty()).then(|| references.into_iter().collect());
                self.embedded()?
                    .list_with_references(actor, request.clone(), ids)
                    .await?
            } else {
                self.remote(actor, &node)
                    .await?
                    .list_files(
                        context(actor),
                        ManagedFileQuery {
                            request: request.clone(),
                            references,
                        },
                    )
                    .await?
            };
            if node != "embedded" {
                self.routes
                    .as_ref()
                    .ok_or_else(unavailable)?
                    .record_page(&actor.user_id, &page.data, &node)
                    .await?;
            }
            if single {
                return Ok(page);
            }
            more |= page.next_cursor.is_some();
            data.extend(page.data);
            data.sort_by(|a, b| (b.created_at, &b.file_id).cmp(&(a.created_at, &a.file_id)));
            more |= data.len() > limit;
            data.truncate(limit);
        }
        let next_cursor = if more {
            data.last().map(FileService::list_cursor).transpose()?
        } else {
            None
        };
        Ok(FileListResponse { data, next_cursor })
    }

    pub(super) async fn read_at(
        &self,
        actor: &Actor,
        node: &str,
        id: &str,
    ) -> TalosResult<FileInfo> {
        let request = FileReadRequest {
            file_id: id.to_owned(),
        };
        if node == "embedded" {
            return Ok(self.embedded()?.read(actor, request).await?.file);
        }
        let file = self
            .remote(actor, node)
            .await?
            .read_file(context(actor), request)
            .await?;
        if file.file_id != id {
            return Err(unavailable());
        }
        Ok(file)
    }

    pub async fn read(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<FileReadResponse> {
        let node = self.owner(actor, &request.file_id).await?;
        Ok(FileReadResponse {
            file: self.read_at(actor, &node, &request.file_id).await?,
        })
    }

    pub async fn update(
        &self,
        actor: &Actor,
        request: FileUpdateRequest,
    ) -> TalosResult<FileUpdateResponse> {
        let node = self.owner(actor, &request.file_id).await?;
        if node == "embedded" {
            return self.embedded()?.update(actor, request).await;
        }
        Ok(FileUpdateResponse {
            file: self
                .remote(actor, &node)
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
        let node = self.owner(actor, &request.file_id).await?;
        if node == "embedded" {
            return self.embedded()?.delete(actor, request).await;
        }
        let id = request.file_id.clone();
        let result = self
            .remote(actor, &node)
            .await?
            .delete_file(context(actor), request)
            .await?;
        if let Some(routes) = &self.routes {
            routes.remove(&actor.user_id, &id, &node).await?;
        }
        Ok(result)
    }

    pub async fn ensure_project_has_no_files(
        &self,
        actor: &Actor,
        project_id: &str,
    ) -> TalosResult<()> {
        let project = self.access.get_project(actor, project_id).await?;
        let node = self.catalog(actor, project.execution_node_id).await?;
        if let Some(local) = &self.local {
            local.ensure_project_has_no_files(project_id).await?;
        }
        if node == "embedded" {
            return Ok(());
        }
        self.remote(actor, &node)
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
        let node = self.owner(actor, id).await?;
        if node == "embedded" {
            return self.embedded()?.read_preview_range(actor, id, range).await;
        }
        let worker = self.remote(actor, &node).await?;
        Self::range(&*worker, context(actor), id, range, false).await
    }

    async fn range(
        worker: &dyn WorkerEnvironment,
        scope: agent_protocol::WorkerEnvironmentContext,
        id: &str,
        range: Range<u64>,
        attachment: bool,
    ) -> TalosResult<FileContent> {
        let limit = range.end.saturating_sub(range.start);
        let part = worker
            .read_file_range(
                scope,
                ManagedFileRange {
                    file_id: id.to_owned(),
                    offset: range.start,
                    limit,
                    attachment,
                },
            )
            .await?;
        if part.file.file_id != id
            || part.data.len() as u64 != part.file.size_bytes.saturating_sub(range.start).min(limit)
        {
            return Err(unavailable());
        }
        Ok(FileContent {
            file: part.file,
            bytes: part.data,
        })
    }

    pub async fn read_content(
        &self,
        actor: &Actor,
        request: FileReadRequest,
    ) -> TalosResult<FileContent> {
        let node = self.owner(actor, &request.file_id).await?;

        if node == "embedded" {
            return self.embedded()?.read_content(actor, request).await;
        }
        let worker = self.remote(actor, &node).await?;
        self.remote_content(&*worker, context(actor), &request.file_id)
            .await
    }

    async fn remote_content(
        &self,
        worker: &dyn WorkerEnvironment,
        scope: agent_protocol::WorkerEnvironmentContext,
        id: &str,
    ) -> TalosResult<FileContent> {
        let limit = u64::from(FILE_PREVIEW_MAX_READ_BYTES);
        let first = Self::range(worker, scope.clone(), id, 0..limit, true).await?;
        let file = &first.file;
        if file.size_bytes
            > self
                .limits
                .max_turn_file_bytes
                .min(self.limits.max_upload_bytes)
        {
            return Err(attachments::limit_error());
        }
        if first.bytes.len() as u64 == file.size_bytes {
            return Ok(first);
        }
        let mut bytes = bytes::BytesMut::from(first.bytes.as_ref());
        while (bytes.len() as u64) < file.size_bytes {
            let offset = bytes.len() as u64;
            let part = Self::range(worker, scope.clone(), id, offset..offset + limit, true).await?;
            if &part.file != file {
                return Err(unavailable());
            }
            bytes.extend_from_slice(&part.bytes);
        }
        Ok(FileContent {
            file: first.file,
            bytes: bytes.freeze(),
        })
    }
}
