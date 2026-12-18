//! Foreground artifacts: inline bytes and completed additions in the bound workspace.
use std::collections::BTreeMap;
use std::path::Path;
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
        let filename = format!("agent-output.{}", detected.extension());
        let item = self
            .save(provider, context, filename, bytes, Some(mime))
            .await?;
        // Preserve the block position for later chunks without retaining its bytes.
        content.content = ContentBlock::from("");
        Ok(Some(item))
    }

    pub(crate) async fn workspace_file(
        &mut self,
        provider: &crate::ProviderInner,
        context: &AgentSessionContext,
        path: &Path,
    ) -> AgentResult<Option<TalosContentItem>> {
        let root = &context.workspace.root;
        let relative = path.strip_prefix(root).unwrap_or(path);
        let Some(filename) = artifact_name(root, relative) else {
            return Ok(None);
        };
        let limits = &provider.file_limits;
        let max = limits
            .max_upload_bytes
            .min(limits.max_turn_file_bytes.saturating_sub(self.bytes));
        if self.saved.len() >= limits.max_files_per_turn
            || filename.len() > limits.max_filename_bytes
            || max == 0
        {
            return Ok(None);
        }
        let Ok(read) =
            talos_fs::RootedDirectory::open(root).and_then(|dir| dir.read(relative, 0..max))
        else {
            return Ok(None);
        };
        if read.size_bytes != read.bytes.len() as u64 {
            return Ok(None);
        }
        match self
            .save(provider, context, filename.into(), read.bytes, None)
            .await
        {
            Ok(item) => Ok(Some(item)),
            Err(error) if error.is_code(ErrorCode::UnsupportedMediaType) => Ok(None),
            Err(error) => Err(error),
        }
    }

    async fn save(
        &mut self,
        provider: &crate::ProviderInner,
        context: &AgentSessionContext,
        filename: String,
        bytes: Vec<u8>,
        mime: Option<&str>,
    ) -> AgentResult<TalosContentItem> {
        let limits = &provider.file_limits;
        // A full snapshot may repeat a streamed block. Keep only the saved
        // metadata and the content digest across updates and approval pauses.
        let key: [u8; 32] = Sha256::new()
            .chain_update(filename.as_bytes())
            .chain_update([0])
            .chain_update(&bytes)
            .finalize()
            .into();
        let count = self.saved.len();
        let file = match self.saved.entry(key) {
            std::collections::btree_map::Entry::Occupied(entry) => entry.into_mut(),
            std::collections::btree_map::Entry::Vacant(entry) => {
                let size = bytes.len() as u64;
                if count >= limits.max_files_per_turn
                    || size > limits.max_upload_bytes
                    || size > limits.max_turn_file_bytes.saturating_sub(self.bytes)
                {
                    return Err(too_large());
                }
                let output = ToolOutputFile {
                    filename,
                    bytes: bytes.into(),
                };
                let file = (provider.save_file)(
                    context,
                    output,
                    mime.unwrap_or("application/octet-stream").into(),
                )
                .await?;
                if mime.is_some_and(|expected| file.mime_type != expected)
                    || file.size_bytes != size
                    || file.file_id.is_empty()
                {
                    return Err(TalosError::new(
                        ErrorCode::UnsupportedMediaType,
                        "Invalid saved ACP file",
                    ));
                }
                self.bytes += size;
                entry.insert(file)
            }
        };
        let item = if file.mime_type.starts_with("image/") {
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
        Ok(item)
    }
}

// Only document and media additions are deliverables. The File service still
// detects the MIME type and applies the configured allowlist to their bytes.
fn artifact_name<'a>(root: &Path, relative: &'a Path) -> Option<&'a str> {
    const DOCUMENTS: &[&str] = &[
        "txt", "md", "markdown", "csv", "pdf", "doc", "docx", "xls", "xlsx", "pptx", "png", "jpg",
        "jpeg", "webp", "html", "json",
    ];
    const INTERNAL: &[&str] = &[
        "agents",
        "sessions",
        "memory",
        "memory.md",
        "identity.md",
        "soul.md",
        "user.md",
        "heartbeat.md",
        "agents.md",
        "profile.json",
    ];
    let extension = relative.extension()?.to_str()?.to_ascii_lowercase();
    if !DOCUMENTS.contains(&extension.as_str()) {
        return None;
    }
    let mut resolved = root.to_owned();
    for part in relative.components() {
        let std::path::Component::Normal(name) = part else {
            return None;
        };
        let name = name.to_str()?.to_ascii_lowercase();
        if name.starts_with('.') || INTERNAL.contains(&name.as_str()) {
            return None;
        }
        resolved.push(part);
        if resolved.is_symlink() {
            return None;
        }
    }
    relative.file_name()?.to_str()
}

fn too_large() -> TalosError {
    TalosError::new(
        ErrorCode::UploadTooLarge,
        "ACP Tool output exceeds the Turn file limits",
    )
}

#[cfg(test)]
#[path = "files_tests.rs"]
mod tests;
