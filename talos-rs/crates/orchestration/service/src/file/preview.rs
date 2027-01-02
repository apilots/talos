//! Unified ephemeral preview ownership. Transports never select a filesystem root.
use crate::{Actor, TalosService};
use agent_protocol::{EnvironmentContext, NodeEnvironment};
use std::sync::Arc;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;

const PREVIEW_LIFETIME_SECONDS: i64 = 15 * 60;

pub(crate) struct PreviewGrant {
    access_scope: Option<[u8; 32]>,
    actor: Actor,
    descriptor: FilePreviewDescriptor,
    source: PreviewBinding,
    host: Option<PreviewHost>,
}

enum PreviewBinding {
    File {
        file_id: String,
    },
    Session {
        session_id: String,
        scope: SessionPreviewScope,
    },
}

enum SessionPreviewScope {
    Absolute,
    Relative(Option<SessionWorktreeBinding>),
}

struct PreviewHost {
    environment: Arc<dyn NodeEnvironment>,
    context: EnvironmentContext,
    handle: String,
}

impl TalosService {
    /// The product composition reuses the isolated preview origin for personal relay URLs.
    pub fn file_preview_origin(&self) -> Option<&str> {
        self.file_preview_base_url.as_deref()
    }

    pub async fn prepare_file_preview(
        &self,
        actor: &Actor,
        request: FilePreviewPrepareRequest,
    ) -> TalosResult<FilePreviewDescriptor> {
        self.prepare_file_preview_scoped(actor, request, None).await
    }

    pub async fn prepare_file_preview_scoped(
        &self,
        actor: &Actor,
        request: FilePreviewPrepareRequest,
        access_scope: Option<[u8; 32]>,
    ) -> TalosResult<FilePreviewDescriptor> {
        let mut target = actor.clone();
        let (source, entry_path, metadata, host) = match request.source {
            FilePreviewSource::File { file_id, node_id } => {
                let node =
                    node_id.unwrap_or_else(|| super::FileGateway::selected(actor).to_owned());
                if !actor.matches_selected_computer(&node) {
                    return Err(preview_not_found());
                }
                target.selected_computer = Some(node);
                let actor = &target;
                let FileReadResponse { file } =
                    self.files.read(actor, FileReadRequest { file_id }).await?;
                let file_id = file.file_id;
                let metadata = FilePreviewMetadata {
                    name: file.original_filename,
                    mime_type: file.mime_type,
                    size_bytes: file.size_bytes,
                };
                let conversion = if talos_file_preview::needs_document(&metadata)
                    && metadata.size_bytes <= self.files.limits().max_upload_bytes
                {
                    let environment = self
                        .local_environment(actor, actor.selected_computer.as_deref())
                        .await?;
                    let context = crate::access::environment_context(actor);
                    let result = environment
                        .preview_resource(
                            context.clone(),
                            PreviewResourceRequest::OpenFile {
                                metadata: metadata.clone(),
                                expires_at: chrono::Utc::now().timestamp()
                                    + PREVIEW_LIFETIME_SECONDS,
                                max_bytes: self.files.limits().max_upload_bytes,
                            },
                        )
                        .await?;
                    let PreviewResourceResponse::Opened { handle, .. } = result else {
                        return Err(unexpected_result());
                    };
                    let host = PreviewHost {
                        environment,
                        context,
                        handle,
                    };
                    if let Err(error) = self
                        .write_preview_file(actor, &file_id, &metadata, &host)
                        .await
                    {
                        if let Err(cleanup) = close_preview_host(&host).await {
                            talos_logging::report_error(&cleanup);
                        }
                        return Err(error);
                    }
                    Some(host)
                } else {
                    None
                };
                (
                    PreviewBinding::File { file_id },
                    metadata.name.clone(),
                    metadata,
                    conversion,
                )
            }
            FilePreviewSource::SessionPath { session_id, path } => {
                let session = self.access.load_session(actor, &session_id).await?;
                target.selected_computer = Some(LOCAL_COMPUTER_ID.to_owned());
                let environment = self
                    .access
                    .local_environment(actor, LOCAL_COMPUTER_ID)
                    .await?;
                let saved = self
                    .sessions
                    .build_agent_session_context(&session.binding())
                    .await?;
                // Validate the saved Workspace even when a checkout overrides its root.
                let mut context = EnvironmentContext {
                    user_id: saved.workspace.user_id,
                    username: None,
                    workspace_id: Some(saved.workspace.workspace_id),
                };
                let workspace = environment.workspace_info(context.clone()).await?;
                context.username = actor.username.clone();
                let path = std::path::PathBuf::from(path);
                let binding = if path.is_absolute() {
                    self.sessions.execution_worktree_snapshot(&session).await?
                } else {
                    self.sessions.execution_worktree_binding(&session).await?
                };
                let directory = match &binding {
                    Some(binding) => Some(binding.checkout_root.clone()),
                    None => self.sessions.resolve_unbound_directory(&session).await?,
                };
                let scope = if path.is_absolute() {
                    SessionPreviewScope::Absolute
                } else {
                    SessionPreviewScope::Relative(binding)
                };
                let root = directory.unwrap_or_else(|| workspace.user_workspace_dir.into());
                let resource = environment
                    .preview_resource(
                        context.clone(),
                        PreviewResourceRequest::Open {
                            root,
                            path,
                            expires_at: chrono::Utc::now().timestamp() + PREVIEW_LIFETIME_SECONDS,
                        },
                    )
                    .await?;
                let PreviewResourceResponse::Opened {
                    handle,
                    resource_path,
                    metadata,
                } = resource
                else {
                    return Err(unexpected_result());
                };
                (
                    PreviewBinding::Session { session_id, scope },
                    resource_path,
                    metadata,
                    Some(PreviewHost {
                        environment,
                        context,
                        handle,
                    }),
                )
            }
        };
        let preview_id = uuid::Uuid::new_v4().to_string();
        let resource_base_url = self
            .file_preview_base_url
            .as_ref()
            .filter(|_| access_scope.is_none())
            .map(|base| {
                let mut origin = url::Url::parse(base).map_err(|error| {
                    TalosError::internal_with_source(
                        "Resolve the configured preview origin.",
                        error,
                    )
                })?;
                let host = origin
                    .host_str()
                    .ok_or_else(|| TalosError::internal("Preview origin has no host."))?;
                origin
                    .set_host(Some(&format!("{preview_id}.{host}")))
                    .map_err(|error| {
                        TalosError::internal_with_source(
                            "Resolve the preview resource host.",
                            error,
                        )
                    })?;
                Ok::<_, TalosError>(origin.to_string())
            })
            .transpose()?;
        let mut descriptor = FilePreviewDescriptor {
            preview_id,
            resource_base_url,
            entry_path,
            metadata,
            document: None,
            expires_at: chrono::Utc::now().timestamp() + PREVIEW_LIFETIME_SECONDS,
        };
        let mut grant = PreviewGrant {
            access_scope,
            actor: target,
            descriptor: descriptor.clone(),
            source,
            host,
        };
        if talos_file_preview::needs_document(&descriptor.metadata) {
            let limit = self.files.limits().max_upload_bytes;
            let document = if descriptor.metadata.size_bytes > limit {
                FilePreviewDocument::Unavailable {
                    reason: FilePreviewDocumentUnavailable::TooLarge,
                }
            } else {
                let host = grant.host.as_ref().ok_or_else(unexpected_result)?;
                match host
                    .environment
                    .preview_resource(
                        host.context.clone(),
                        PreviewResourceRequest::PrepareDocument {
                            handle: host.handle.clone(),
                            max_bytes: limit,
                        },
                    )
                    .await
                {
                    Ok(PreviewResourceResponse::Document(document)) => document,
                    result => {
                        if let Err(cleanup) = close_preview_host(host).await {
                            talos_logging::report_error(&cleanup);
                        }
                        return Err(result.err().unwrap_or_else(unexpected_result));
                    }
                }
            };
            descriptor.document = Some(document);
            grant.descriptor = descriptor.clone();
        }
        let mut previews = self
            .file_previews
            .lock()
            .map_err(|_| preview_state_error())?;
        previews.insert(descriptor.preview_id.clone(), Arc::new(grant));
        let weak = Arc::downgrade(&self.file_previews);
        let expired_id = descriptor.preview_id.clone();
        let lifetime = descriptor
            .expires_at
            .saturating_sub(chrono::Utc::now().timestamp())
            .max(0) as u64;
        tokio::spawn(async move {
            tokio::time::sleep(std::time::Duration::from_secs(lifetime)).await;
            if let Some(previews) = weak.upgrade() {
                if let Ok(mut previews) = previews.lock() {
                    previews.remove(&expired_id);
                }
            }
        });
        Ok(descriptor)
    }

    pub async fn read_file_preview(
        &self,
        actor: &Actor,
        request: FilePreviewReadRequest,
    ) -> TalosResult<FilePreviewBytes> {
        self.read_file_preview_scoped(actor, request, None).await
    }

    pub async fn read_file_preview_scoped(
        &self,
        actor: &Actor,
        request: FilePreviewReadRequest,
        access_scope: Option<[u8; 32]>,
    ) -> TalosResult<FilePreviewBytes> {
        let grant = self.preview_grant(&request.preview_id, access_scope)?;
        if grant.actor.user_id != actor.user_id {
            return Err(preview_not_found());
        }
        let mut actor = actor.clone();
        actor.selected_computer = grant.actor.selected_computer.clone();
        self.read_preview_grant(&grant, &actor, request).await
    }

    /// Only resource-origin transports use the scoped opaque capability directly.
    /// SDK/RPC callers always use actor-authorized read_file_preview instead.
    pub async fn read_file_preview_capability(
        &self,
        request: FilePreviewReadRequest,
    ) -> TalosResult<FilePreviewBytes> {
        self.read_file_preview_capability_scoped(request, None)
            .await
    }

    pub async fn read_file_preview_capability_scoped(
        &self,
        request: FilePreviewReadRequest,
        access_scope: Option<[u8; 32]>,
    ) -> TalosResult<FilePreviewBytes> {
        let grant = self.preview_grant(&request.preview_id, access_scope)?;
        self.read_preview_grant(&grant, &grant.actor, request).await
    }

    /// Internal resource transport only. Bind the cache partition to the
    /// authorized grant, never a client header. This tuple is not a wire type.
    pub async fn file_preview_metadata_with_owner(
        &self,
        request: FilePreviewReadRequest,
    ) -> TalosResult<(FilePreviewMetadata, String)> {
        self.file_preview_metadata_with_owner_scoped(request, None)
            .await
    }

    pub async fn file_preview_metadata_with_owner_scoped(
        &self,
        request: FilePreviewReadRequest,
        access_scope: Option<[u8; 32]>,
    ) -> TalosResult<(FilePreviewMetadata, String)> {
        let grant = self.preview_grant(&request.preview_id, access_scope)?;
        let read = self
            .read_preview_grant(
                &grant,
                &grant.actor,
                FilePreviewReadRequest {
                    offset: 0,
                    limit: 0,
                    ..request
                },
            )
            .await?;
        Ok((read.metadata, grant.actor.user_id.clone()))
    }

    async fn read_preview_grant(
        &self,
        grant: &PreviewGrant,
        actor: &Actor,
        request: FilePreviewReadRequest,
    ) -> TalosResult<FilePreviewBytes> {
        if request.limit > talos_types::FILE_PREVIEW_MAX_READ_BYTES {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Preview reads are limited to one MiB per request.",
            ));
        }
        if let Some(FilePreviewDocument::Pdf { resource_path }) = &grant.descriptor.document {
            if resource_path == &request.resource_path {
                match &grant.source {
                    PreviewBinding::File { file_id } => {
                        self.files
                            .read(
                                actor,
                                FileReadRequest {
                                    file_id: file_id.clone(),
                                },
                            )
                            .await?;
                    }
                    PreviewBinding::Session { session_id, scope } => {
                        self.check_session_preview(actor, session_id, scope).await?;
                    }
                }
                let host = grant.host.as_ref().ok_or_else(unexpected_result)?;
                return read_preview_host(host, request).await;
            }
        }
        self.read_preview_source(grant, actor, request).await
    }

    async fn write_preview_file(
        &self,
        actor: &Actor,
        file_id: &str,
        metadata: &FilePreviewMetadata,
        host: &PreviewHost,
    ) -> TalosResult<()> {
        let mut offset = 0;
        while offset < metadata.size_bytes {
            let end = offset
                .saturating_add(u64::from(FILE_PREVIEW_MAX_READ_BYTES))
                .min(metadata.size_bytes);
            let part = self
                .files
                .read_preview_range(actor, file_id, offset..end)
                .await?;
            if part.file.size_bytes != metadata.size_bytes
                || part.bytes.len() as u64 != end - offset
            {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "The file changed while preparing its preview.",
                ));
            }
            let result = host
                .environment
                .preview_resource(
                    host.context.clone(),
                    PreviewResourceRequest::Write {
                        handle: host.handle.clone(),
                        offset,
                        data: part.bytes,
                    },
                )
                .await?;
            if !matches!(result, PreviewResourceResponse::Written) {
                return Err(unexpected_result());
            }
            offset = end;
        }
        Ok(())
    }

    async fn check_session_preview(
        &self,
        actor: &Actor,
        session_id: &str,
        scope: &SessionPreviewScope,
    ) -> TalosResult<()> {
        let session = self.access.load_session(actor, session_id).await?;
        if let SessionPreviewScope::Relative(authorized) = scope {
            let current = self.sessions.execution_worktree_snapshot(&session).await?;
            if *authorized != current {
                return Err(TalosError::new(
                    ErrorCode::PermissionDenied,
                    "The Session working directory changed. Open the file again.",
                ));
            }
        }
        Ok(())
    }

    async fn read_preview_source(
        &self,
        grant: &PreviewGrant,
        actor: &Actor,
        request: FilePreviewReadRequest,
    ) -> TalosResult<FilePreviewBytes> {
        match &grant.source {
            PreviewBinding::File { file_id } => {
                if request.resource_path != grant.descriptor.entry_path {
                    return Err(preview_not_found());
                }
                let range = request.offset..request.offset.saturating_add(u64::from(request.limit));
                let content = self.files.read_preview_range(actor, file_id, range).await?;
                Ok(FilePreviewBytes {
                    metadata: FilePreviewMetadata {
                        name: content.file.original_filename,
                        mime_type: content.file.mime_type,
                        size_bytes: content.file.size_bytes,
                    },
                    offset: request.offset,
                    data: content.bytes,
                })
            }
            PreviewBinding::Session { session_id, scope } => {
                self.check_session_preview(actor, session_id, scope).await?;
                let host = grant.host.as_ref().ok_or_else(unexpected_result)?;
                read_preview_host(host, request).await
            }
        }
    }

    pub async fn close_file_preview(
        &self,
        actor: &Actor,
        request: FilePreviewCloseRequest,
    ) -> TalosResult<FilePreviewCloseResponse> {
        self.close_file_preview_scoped(actor, request, None).await
    }

    pub async fn close_file_preview_scoped(
        &self,
        actor: &Actor,
        request: FilePreviewCloseRequest,
        access_scope: Option<[u8; 32]>,
    ) -> TalosResult<FilePreviewCloseResponse> {
        let removed = {
            let mut previews = self
                .file_previews
                .lock()
                .map_err(|_| preview_state_error())?;
            if previews.get(&request.preview_id).is_some_and(|grant| {
                grant.actor.user_id != actor.user_id || grant.access_scope != access_scope
            }) {
                return Err(preview_not_found());
            }
            previews.remove(&request.preview_id)
        };
        if let Some(host) = removed.as_ref().and_then(|grant| grant.host.as_ref()) {
            close_preview_host(host).await?;
        }
        Ok(FilePreviewCloseResponse {
            closed: removed.is_some(),
        })
    }

    fn preview_grant(
        &self,
        preview_id: &str,
        access_scope: Option<[u8; 32]>,
    ) -> TalosResult<Arc<PreviewGrant>> {
        let mut previews = self
            .file_previews
            .lock()
            .map_err(|_| preview_state_error())?;
        let grant = previews
            .get(preview_id)
            .cloned()
            .ok_or_else(preview_not_found)?;
        if grant.access_scope != access_scope {
            return Err(preview_not_found());
        }
        if grant.descriptor.expires_at <= chrono::Utc::now().timestamp() {
            previews.remove(preview_id);
            return Err(preview_not_found());
        }
        Ok(grant)
    }
}
fn preview_not_found() -> TalosError {
    TalosError::new(
        ErrorCode::ResourceNotFound,
        "The preview is unavailable or expired. Open the file again.",
    )
}
fn preview_state_error() -> TalosError {
    TalosError::internal("File preview state is unavailable.")
}

fn unexpected_result() -> TalosError {
    TalosError::internal("Execution host returned an unexpected preview result.")
}
async fn close_preview_host(host: &PreviewHost) -> TalosResult<()> {
    match host
        .environment
        .preview_resource(
            host.context.clone(),
            PreviewResourceRequest::Close {
                handle: host.handle.clone(),
            },
        )
        .await?
    {
        PreviewResourceResponse::Closed => Ok(()),
        _ => Err(unexpected_result()),
    }
}
async fn read_preview_host(
    host: &PreviewHost,
    request: FilePreviewReadRequest,
) -> TalosResult<FilePreviewBytes> {
    match host
        .environment
        .preview_resource(
            host.context.clone(),
            PreviewResourceRequest::Read {
                handle: host.handle.clone(),
                path: request.resource_path.into(),
                offset: request.offset,
                limit: request.limit,
            },
        )
        .await?
    {
        PreviewResourceResponse::Content(content) => Ok(content),
        _ => Err(unexpected_result()),
    }
}
