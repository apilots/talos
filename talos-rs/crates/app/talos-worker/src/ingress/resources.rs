//! Concrete tool integration for the shared authenticated resource client.
use agent_client::AgentSessionDataClient;
use agent_pb as pb;
use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::{Attachment, AttachmentKind};
use talos_tools::{AutomationControl, AutomationControlFuture, ToolImageStore};
use talos_types::FileInfo;

/// Adapts the existing resource client to interfaces consumed by Worker execution.
#[derive(Clone)]
pub struct WorkerSessionResources {
    client: AgentSessionDataClient,
}

impl WorkerSessionResources {
    pub fn new(client: AgentSessionDataClient) -> Self {
        Self { client }
    }
}

impl AttachmentReader for WorkerSessionResources {
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        file_ids: &'a [String],
    ) -> agent_protocol::AgentFuture<'a, TalosResult<Vec<ResolvedAttachment>>> {
        self.client.read(scope, file_ids)
    }
}

impl AutomationControl for WorkerSessionResources {
    fn execute(&self, request: talos_types::AutomationModelRequest) -> AutomationControlFuture<'_> {
        Box::pin(self.client.execute_automation(request))
    }
}

impl ToolImageStore for WorkerSessionResources {
    fn save_files<'a>(
        &'a self,
        _user_id: &'a str,
        files: Vec<talos_types::ToolOutputFile>,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<Vec<FileInfo>>> {
        Box::pin(async move {
            let mut saved = Vec::new();
            for file in files {
                saved.push(
                    self.client
                        .save_tool_file(
                            Attachment::new(
                                AttachmentKind::File,
                                file.filename,
                                "application/octet-stream",
                                file.bytes,
                            ),
                            pb::ToolFilePurpose::BrowserDownload,
                        )
                        .await?,
                );
            }
            Ok(saved)
        })
    }

    fn save<'a>(
        &'a self,
        _user_id: &'a str,
        images: Vec<Attachment>,
    ) -> futures_util::future::BoxFuture<'a, TalosResult<Vec<FileInfo>>> {
        Box::pin(async move {
            let mut files = Vec::with_capacity(images.len());
            for image in images {
                files.push(self.client.save_tool_image(image).await?);
            }
            Ok(files)
        })
    }

    fn read<'a>(
        &'a self,
        _user_id: &'a str,
        file_ids: &'a [String],
    ) -> futures_util::future::BoxFuture<'a, TalosResult<Vec<Attachment>>> {
        Box::pin(async move {
            self.client
                .resolve_attachments(
                    &TurnFileScope {
                        owner_user_id: String::new(),
                        project_id: None,
                    },
                    file_ids,
                )
                .await?
                .into_iter()
                .map(|file| {
                    if !file.media_type.starts_with("image/") {
                        return Err(TalosError::new(
                            ErrorCode::UnsupportedMediaType,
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
