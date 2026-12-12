//! Import only inline foreground Tool bytes, never paths or URIs from the Agent.
use std::collections::BTreeMap;
use std::sync::Arc;

use agent_client_protocol::v2::schema::{ContentBlock, EmbeddedResourceResource, ToolCallContent};
use base64::{engine::general_purpose::STANDARD, Engine};
use sha2::{Digest, Sha256};
use talos_agent::{AgentFuture, AgentResult, AgentSessionContext};
use talos_error::{ErrorCode, TalosError};
use talos_types::{FileInfo, TalosContentItem, ToolOutputFile};

pub(crate) type SaveFile = Arc<
    dyn Fn(
            &AgentSessionContext,
            ToolOutputFile,
            String,
        ) -> AgentFuture<'static, AgentResult<FileInfo>>
        + Send
        + Sync,
>;

#[derive(Default)]
pub(crate) struct TurnFiles {
    saved: BTreeMap<[u8; 32], FileInfo>,
    bytes: u64,
}

impl TurnFiles {
    pub(crate) async fn import(
        &mut self,
        block: &mut ToolCallContent,
        provider: &crate::ProviderInner,
        context: &AgentSessionContext,
    ) -> AgentResult<Option<TalosContentItem>> {
        let ToolCallContent::Content(content) = block else {
            return Ok(None);
        };
        let (encoded, mime) = match &content.content {
            ContentBlock::Image(image) => (&image.data, image.mime_type.as_ref()),
            ContentBlock::Resource(resource) => match &resource.resource {
                EmbeddedResourceResource::BlobResourceContents(blob) => (
                    &blob.blob,
                    blob.mime_type.as_ref().map_or("", AsRef::as_ref),
                ),
                _ => return Ok(None),
            },
            _ => return Ok(None),
        };
        let invalid = || {
            TalosError::new(
                ErrorCode::UnsupportedMediaType,
                "Unsupported ACP Tool file or MIME type",
            )
        };
        let limits = &provider.file_limits;
        let too_large = || {
            TalosError::new(
                ErrorCode::UploadTooLarge,
                "ACP Tool output exceeds the Turn file limits",
            )
        };
        let max = limits.max_upload_bytes.min(limits.max_turn_file_bytes);
        if (encoded.len() as u64 / 4).saturating_mul(3) > max.saturating_add(2) {
            return Err(too_large());
        }
        let bytes = STANDARD.decode(encoded).map_err(|_| invalid())?;
        let detected = infer::get(&bytes).ok_or_else(invalid)?;
        if detected.mime_type() != mime
            || !(matches!(mime, "image/png" | "image/jpeg" | "image/webp")
                || (mime == "application/pdf"
                    && matches!(content.content, ContentBlock::Resource(_))))
        {
            return Err(invalid());
        }
        let suffix = detected.extension();
        // A full snapshot may repeat a streamed block. Keep only the saved
        // metadata and the content digest across updates and approval pauses.
        let key: [u8; 32] = Sha256::digest(&bytes).into();
        let count = self.saved.len();
        let file = match self.saved.entry(key) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let size = bytes.len() as u64;
                if count >= limits.max_files_per_turn
                    || size > max
                    || size > limits.max_turn_file_bytes.saturating_sub(self.bytes)
                {
                    return Err(too_large());
                }
                let output = ToolOutputFile {
                    filename: format!("agent-output.{suffix}"),
                    bytes: bytes.into(),
                };
                let file = (provider.save_file)(context, output, mime.into()).await?;
                if file.mime_type != mime || file.size_bytes != size || file.file_id.is_empty() {
                    return Err(invalid());
                }
                self.bytes += size;
                entry.insert(file)
            }
        };
        let item = if mime.starts_with("image/") {
            TalosContentItem::Image {
                file_id: file.file_id.clone(),
                mime_type: file.mime_type.clone(),
                label: file.original_filename.clone(),
            }
        } else {
            TalosContentItem::Json {
                value: serde_json::json!({"files": [file]}).into(),
            }
        };
        // Preserve the block position for later chunks without retaining its bytes.
        content.content = ContentBlock::from("");
        Ok(Some(item))
    }
}
