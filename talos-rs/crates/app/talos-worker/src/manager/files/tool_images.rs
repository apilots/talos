use std::sync::Arc;

use agent_protocol::{AttachmentReader, TurnFileScope};
use futures_util::future::BoxFuture;

use super::FileService;
use talos_auth::Actor;
use talos_error::{TalosError, TalosResult};
use talos_llm_provider::{Attachment, AttachmentKind};
use talos_tools::ToolImageStore;
use talos_types::{FileInfo, FileScope, FileUploadRequest};

impl ToolImageStore for InvocationFiles {
    fn save_files<'a>(
        &'a self,
        user_id: &'a str,
        files: Vec<talos_types::ToolOutputFile>,
    ) -> BoxFuture<'a, TalosResult<Vec<FileInfo>>> {
        Box::pin(async move {
            let actor = Actor::regular(self.owner_user_id.as_deref().unwrap_or(user_id));
            let mut saved = Vec::new();
            for file in files {
                saved.push(
                    self.files
                        .upload(
                            &actor,
                            FileUploadRequest {
                                filename: file.filename,
                                scope: FileScope::Personal,
                                tags: vec!["browser".into()],
                                metadata: Default::default(),
                            },
                            Box::pin(futures_util::stream::once(async move { Ok(file.bytes) })),
                        )
                        .await?
                        .file,
                );
            }
            Ok(saved)
        })
    }

    fn save<'a>(
        &'a self,
        user_id: &'a str,
        images: Vec<Attachment>,
    ) -> BoxFuture<'a, TalosResult<Vec<FileInfo>>> {
        Box::pin(async move {
            let actor = Actor::regular(self.owner_user_id.as_deref().unwrap_or(user_id));
            let mut files = Vec::<FileInfo>::new();
            for image in images {
                let expected_mime_type = image.media_type;
                let response = self
                    .files
                    .upload(
                        &actor,
                        FileUploadRequest {
                            filename: image.filename,
                            scope: FileScope::Personal,
                            tags: vec!["mcp".into()],
                            metadata: Default::default(),
                        },
                        Box::pin(futures_util::stream::once(async move { Ok(image.bytes) })),
                    )
                    .await?;
                if response.file.mime_type != expected_mime_type {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::UnsupportedMediaType,
                        "The MCP image bytes do not match its declared format.",
                    ));
                }
                files.push(response.file);
            }
            Ok(files)
        })
    }

    fn read<'a>(
        &'a self,
        user_id: &'a str,
        file_ids: &'a [String],
    ) -> BoxFuture<'a, TalosResult<Vec<Attachment>>> {
        Box::pin(async move {
            AttachmentReader::read(
                self,
                &TurnFileScope {
                    owner_user_id: user_id.into(),
                    project_id: None,
                },
                file_ids,
            )
            .await?
            .into_iter()
            .map(|file| {
                if !file.media_type.starts_with("image/") {
                    return Err(TalosError::new(
                        talos_error::ErrorCode::UnsupportedMediaType,
                        "The tool file is not an image.",
                    ));
                }
                Ok(Attachment::new(
                    AttachmentKind::Image,
                    file.filename,
                    file.media_type,
                    file.bytes,
                ))
            })
            .collect()
        })
    }
}

/// Preserve the original callback authority: file access uses the persisted
/// Session owner, not a caller-supplied identity or workspace namespace.
pub struct InvocationFiles {
    owner_user_id: Option<String>,
    files: Arc<FileService>,
    remote: Option<Arc<dyn AttachmentReader>>,
}
impl InvocationFiles {
    pub fn for_worker(files: Arc<FileService>) -> Arc<Self> {
        Arc::new(Self {
            files,
            owner_user_id: None,
            remote: None,
        })
    }

    pub fn for_session(
        files: Arc<FileService>,
        owner_user_id: String,
        remote: Option<Arc<dyn AttachmentReader>>,
    ) -> Arc<Self> {
        Arc::new(Self {
            files,
            owner_user_id: Some(owner_user_id),
            remote,
        })
    }
}
impl AttachmentReader for InvocationFiles {
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        file_ids: &'a [String],
    ) -> talos_agent::AgentFuture<'a, TalosResult<Vec<agent_protocol::ResolvedAttachment>>> {
        Box::pin(async move {
            self.files
                .read_routed(
                    &TurnFileScope {
                        owner_user_id: self
                            .owner_user_id
                            .clone()
                            .unwrap_or_else(|| scope.owner_user_id.clone()),
                        project_id: scope.project_id.clone(),
                    },
                    file_ids,
                    self.remote.as_deref(),
                )
                .await
        })
    }
}
#[cfg(test)]
#[path = "tool_images_tests.rs"]
mod tests;
