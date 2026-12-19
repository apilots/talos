//! Private Manager transport for bounded file transfers.
use crate::{WorkerEnvironment, WorkerEnvironmentContext};
use bytes::Bytes;
use futures_util::StreamExt;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{FileInfo, FileUploadRequest, FileUploadResponse, FILE_PREVIEW_MAX_READ_BYTES};

/// Transport-neutral stream consumed by one file upload.
pub type FileByteStream = futures_util::stream::BoxStream<'static, std::io::Result<Bytes>>;

/// Authorized file bytes, without storage coordinates or transport encoding.
pub struct FileContent {
    pub file: FileInfo,
    pub bytes: Bytes,
}

pub const FILE_CHUNK_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone)]
pub struct ManagedFileRange {
    pub file_id: String,
    pub offset: u64,
    pub limit: u64,
    pub attachment: bool,
}
#[derive(Debug, Clone)]
pub struct ManagedFileBytes {
    pub file: FileInfo,
    pub data: Bytes,
}
#[derive(Debug, Clone)]
pub struct ManagedFileTicket {
    pub upload_id: String,
}
#[derive(Debug, Clone)]
pub struct ManagedFileChunk {
    pub upload_id: String,
    pub offset: u64,
    pub data: Bytes,
}
#[derive(Debug, Clone)]
pub struct ManagedFileFinish {
    pub upload_id: String,
    pub size: u64,
    pub abort: bool,
}
#[derive(Debug, Clone)]
pub struct ManagedFileFinished {
    pub file: Option<FileInfo>,
}
#[derive(Debug, Clone)]
pub struct ManagedFileProject {
    pub project_id: String,
}

#[derive(Debug, Clone, Default)]
pub struct ManagedFileQuery {
    pub request: talos_types::FileListRequest,
}

fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "The file's Computer is unavailable.",
    )
}

pub(crate) async fn upload(
    worker: &(impl WorkerEnvironment + ?Sized),
    scope: WorkerEnvironmentContext,
    request: FileUploadRequest,
    mut body: FileByteStream,
) -> TalosResult<FileUploadResponse> {
    let ticket = worker.begin_file_upload(scope.clone(), request).await?;
    let mut size = 0u64;
    let transfer: TalosResult<()> = async {
        while let Some(part) = body.next().await {
            let mut part =
                part.map_err(|e| TalosError::internal_with_source("File upload interrupted.", e))?;
            while !part.is_empty() {
                let data = part.split_to(part.len().min(FILE_CHUNK_BYTES));
                let length = data.len() as u64;
                worker
                    .write_file_chunk(
                        scope.clone(),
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
            scope,
            ManagedFileFinish {
                upload_id: ticket.upload_id,
                size,
                abort: transfer.is_err(),
            },
        )
        .await;
    transfer?;
    let file = finish?.file.ok_or_else(unavailable)?;
    Ok(FileUploadResponse { file })
}

pub async fn read_range(
    worker: &(impl WorkerEnvironment + ?Sized),
    scope: WorkerEnvironmentContext,
    id: &str,
    range: std::ops::Range<u64>,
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

pub(crate) async fn read_content(
    worker: &(impl WorkerEnvironment + ?Sized),
    scope: WorkerEnvironmentContext,
    id: &str,
    max_bytes: u64,
) -> TalosResult<FileContent> {
    let limit = u64::from(FILE_PREVIEW_MAX_READ_BYTES);
    let first = read_range(worker, scope.clone(), id, 0..limit, true).await?;
    let file = &first.file;
    if file.size_bytes > max_bytes {
        return Err(TalosError::new(
            ErrorCode::AttachmentLimitExceeded,
            "Turn files exceed the byte limit.",
        ));
    }
    if first.bytes.len() as u64 == file.size_bytes {
        return Ok(first);
    }
    let mut bytes = bytes::BytesMut::from(first.bytes.as_ref());
    while (bytes.len() as u64) < file.size_bytes {
        let offset = bytes.len() as u64;
        let part = read_range(
            worker,
            scope.clone(),
            id,
            offset..offset.saturating_add(limit),
            true,
        )
        .await?;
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
