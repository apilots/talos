use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_llm_provider::{Attachment, AttachmentKind, MAX_TOTAL_ATTACHMENT_BYTES};
use tokio::io::AsyncReadExt;

use super::{resolve_requested_path, ReadFileRequest, DEFAULT_LIMIT};
use crate::{runtimes::map_sandbox_error, ToolContext};

/// Detect images by their bytes, using the same authorized descriptor for the full read.
pub(crate) async fn read_image(
    request: &ReadFileRequest,
    context: &ToolContext,
) -> TalosResult<Option<Attachment>> {
    let path = resolve_requested_path(request, context)?;
    let fs = context.sandbox_file_system()?;
    if !fs.metadata(&path).await.map_err(map_sandbox_error)?.is_file {
        return Ok(None);
    }
    let mut file = fs.open_read(&path).await.map_err(map_sandbox_error)?;
    let mut bytes = Vec::new();
    (&mut file)
        .take(64)
        .read_to_end(&mut bytes)
        .await
        .map_err(read_error)?;
    let Some(kind) = infer::get(&bytes).filter(|kind| kind.mime_type().starts_with("image/"))
    else {
        return Ok(None);
    };
    if request.offset != 1
        || request.limit != DEFAULT_LIMIT
        || request.pages.is_some()
        || request.byte_offset.is_some()
        || request.max_bytes.is_some()
    {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Image reads do not support text ranges or page selectors.",
        ));
    }
    let remaining = (MAX_TOTAL_ATTACHMENT_BYTES + 1).saturating_sub(bytes.len());
    file.take(remaining as u64)
        .read_to_end(&mut bytes)
        .await
        .map_err(read_error)?;
    let image = Attachment::new(
        AttachmentKind::Image,
        path.file_name().unwrap_or_default().to_string_lossy(),
        kind.mime_type(),
        bytes.into(),
    );
    talos_llm_provider::validate_inline_attachments(std::slice::from_ref(&image), |_| true)?;
    Ok(Some(image))
}

fn read_error(error: std::io::Error) -> TalosError {
    TalosError::from_source(
        ErrorCode::ToolExecutionFailed,
        "Failed to read file bytes.",
        error,
    )
}
