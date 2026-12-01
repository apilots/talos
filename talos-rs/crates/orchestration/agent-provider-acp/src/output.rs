//! Persist external media through the existing authorized file owner before publishing references.

use agent_client_protocol::{v1, v2::schema::*};
use base64::Engine;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use talos_agent::AgentResult;
use talos_agent_api::*;
use talos_error::{ErrorCode, TalosError};
use talos_tools::ToolImageStore;
use talos_types::{FileInfo, TalosContentItem, ToolOutputFile, ToolOutputFilePurpose};
use tokio::sync::Mutex;

pub(crate) struct Output {
    store: Option<Arc<dyn ToolImageStore>>,
    user_id: String,
    files: Mutex<std::collections::VecDeque<(String, FileInfo)>>,
}

impl Output {
    pub(crate) fn new(store: Option<Arc<dyn ToolImageStore>>, user_id: String) -> Self {
        Self {
            store,
            user_id,
            files: Mutex::new(Default::default()),
        }
    }

    pub(crate) async fn block(
        &self,
        block: ContentBlock,
        role: AgentAttachmentRole,
    ) -> AgentResult<Vec<AgentMessageBlockContent>> {
        let content =
            match block {
                ContentBlock::Text(text) => {
                    return Ok(vec![match role {
                        AgentAttachmentRole::User => AgentMessageBlockContent::UserContent(
                            talos_types::AgentUserContent::Text { text: text.text },
                        ),
                        AgentAttachmentRole::Assistant => {
                            AgentMessageBlockContent::AssistantText(AgentAssistantText {
                                phase: AgentAssistantTextPhase::Commentary,
                                text: text.text,
                            })
                        }
                        AgentAttachmentRole::Reasoning => {
                            AgentMessageBlockContent::Reasoning(AgentReasoning { text: text.text })
                        }
                    }])
                }
                ContentBlock::ResourceLink(link) => {
                    return Ok(vec![AgentMessageBlockContent::ResourceReference(
                        AgentResourceReference {
                            uri: link.uri,
                            mime_type: link.mime_type.map(|mime| mime.0.to_string()),
                            title: link.title.or(Some(link.name)),
                            role,
                        },
                    )])
                }
                ContentBlock::Image(image) => {
                    let file = self
                        .save(
                            decode(&image.data)?,
                            image.mime_type.0.as_ref(),
                            "External image",
                        )
                        .await?;
                    let mut blocks = vec![attachment(&file, role)];
                    if let Some(uri) = image.uri {
                        blocks.push(reference(uri, Some(file.mime_type.clone()), role));
                    }
                    return Ok(blocks);
                }
                ContentBlock::Audio(audio) => {
                    let file = self
                        .save(
                            decode(&audio.data)?,
                            audio.mime_type.0.as_ref(),
                            "External audio",
                        )
                        .await?;
                    return Ok(vec![attachment(&file, role)]);
                }
                ContentBlock::Resource(resource) => match resource.resource {
                    EmbeddedResourceResource::TextResourceContents(resource) => (
                        resource.text.into_bytes(),
                        resource
                            .mime_type
                            .map(|mime| mime.0.to_string())
                            .unwrap_or_else(|| "text/plain".into()),
                        resource.uri,
                    ),
                    EmbeddedResourceResource::BlobResourceContents(resource) => (
                        decode(&resource.blob)?,
                        resource
                            .mime_type
                            .map(|mime| mime.0.to_string())
                            .unwrap_or_else(|| "application/octet-stream".into()),
                        resource.uri,
                    ),
                    _ => return Err(unsupported()),
                },
                _ => return Err(unsupported()),
            };
        let file = self
            .save(content.0, &content.1, "External resource")
            .await?;
        Ok(vec![
            attachment(&file, role),
            reference(content.2, Some(content.1), role),
        ])
    }

    pub(crate) async fn v1(
        &self,
        block: v1::schema::ContentBlock,
        role: AgentAttachmentRole,
    ) -> AgentResult<Vec<AgentMessageBlockContent>> {
        // Standard content blocks share the wire representation across ACP versions.
        let value = serde_json::to_value(block).map_err(|error| {
            TalosError::internal_with_source("Could not convert ACP content", error)
        })?;
        let block = serde_json::from_value(value).map_err(|error| {
            TalosError::internal_with_source("Unsupported ACP content version", error)
        })?;
        self.block(block, role).await
    }

    pub(crate) async fn v1_tool(
        &self,
        content: v1::schema::ToolCallContent,
    ) -> AgentResult<Vec<TalosContentItem>> {
        match content {
            v1::schema::ToolCallContent::Content(content) => {
                let value = serde_json::to_value(content.content).map_err(|error| {
                    TalosError::internal_with_source("Could not convert ACP tool content", error)
                })?;
                let block: ContentBlock = serde_json::from_value(value).map_err(|error| {
                    TalosError::internal_with_source("Unsupported ACP tool content version", error)
                })?;
                self.tool(ToolCallContent::from(block)).await
            }
            v1::schema::ToolCallContent::Diff(diff) => Ok(vec![crate::tools::v1_diff(diff)]),
            _ => Err(unsupported()),
        }
    }

    pub(crate) async fn tool(&self, block: ToolCallContent) -> AgentResult<Vec<TalosContentItem>> {
        let ToolCallContent::Content(content) = block else {
            return Ok(crate::tools::v2_content(block));
        };
        let blocks = self
            .block(content.content, AgentAttachmentRole::Assistant)
            .await?;
        Ok(blocks
            .into_iter()
            .filter_map(|block| match block {
                AgentMessageBlockContent::AssistantText(text) => {
                    Some(TalosContentItem::Text { text: text.text })
                }
                AgentMessageBlockContent::Attachment(file)
                    if file.mime_type.starts_with("image/") =>
                {
                    Some(TalosContentItem::Image {
                        file_id: file.file_id,
                        mime_type: file.mime_type,
                        label: file.label,
                    })
                }
                AgentMessageBlockContent::Attachment(file) => Some(TalosContentItem::File {
                    file_id: file.file_id,
                    mime_type: file.mime_type,
                    label: file.label,
                }),
                AgentMessageBlockContent::ResourceReference(resource) => {
                    Some(TalosContentItem::ExternalResourceRef {
                        uri: resource.uri,
                        mime_type: resource.mime_type,
                        title: resource.title,
                    })
                }
                _ => None,
            })
            .collect())
    }

    pub(crate) async fn result_content(
        &self,
        update: &ToolCallUpdate,
    ) -> AgentResult<Option<Vec<TalosContentItem>>> {
        use agent_client_protocol::schema::MaybeUndefined;
        if update.content.is_undefined() && update.raw_output.is_undefined() {
            return Ok(None);
        }
        let mut content = Vec::new();
        if let MaybeUndefined::Value(blocks) = &update.content {
            for block in blocks {
                content.extend(self.tool(block.clone()).await?);
            }
        }
        if let MaybeUndefined::Value(raw) = &update.raw_output {
            content.push(TalosContentItem::Json {
                value: raw.clone().into(),
            });
        }
        Ok(Some(content))
    }

    async fn save(&self, bytes: Vec<u8>, mime: &str, label: &str) -> AgentResult<FileInfo> {
        let mut hash = Sha256::new();
        hash.update(mime);
        hash.update([0]);
        hash.update(&bytes);
        let hash = format!("{:x}", hash.finalize());
        let mut files = self.files.lock().await;
        if let Some((_, file)) = files.iter().find(|(key, _)| key == &hash) {
            return Ok(file.clone());
        }
        let store = self.store.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "External Agent output file storage is unavailable",
            )
        })?;
        let mut stored = store
            .save_files(
                &self.user_id,
                vec![ToolOutputFile {
                    filename: label.to_owned(),
                    mime_type: Some(mime.to_owned()),
                    purpose: ToolOutputFilePurpose::AgentOutput,
                    bytes: bytes.into(),
                }],
            )
            .await?;
        if stored.len() != 1 {
            return Err(TalosError::internal(
                "External Agent output storage returned an invalid file result",
            ));
        }
        let file = stored.remove(0);
        if files.len() == 128 {
            files.pop_front();
        }
        files.push_back((hash, file.clone()));
        Ok(file)
    }
}
fn attachment(file: &FileInfo, role: AgentAttachmentRole) -> AgentMessageBlockContent {
    AgentMessageBlockContent::Attachment(AgentAttachment {
        file_id: file.file_id.clone(),
        mime_type: file.mime_type.clone(),
        label: file.original_filename.clone(),
        role,
    })
}
fn reference(
    uri: String,
    mime_type: Option<String>,
    role: AgentAttachmentRole,
) -> AgentMessageBlockContent {
    AgentMessageBlockContent::ResourceReference(AgentResourceReference {
        uri,
        mime_type,
        title: None,
        role,
    })
}
fn decode(data: &str) -> AgentResult<Vec<u8>> {
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|error| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "External Agent returned invalid media bytes",
                error,
            )
        })
}
fn unsupported() -> TalosError {
    TalosError::new(
        ErrorCode::UnsupportedMediaType,
        "External Agent returned an unsupported output content type",
    )
}

#[cfg(test)]
#[path = "output_tests.rs"]
pub(crate) mod tests;
