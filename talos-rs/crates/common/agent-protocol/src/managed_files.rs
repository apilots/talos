//! Private Manager transport for bounded file transfers.
use crate::{EnvironmentContext, NodeEnvironment};
use bytes::Bytes;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::FileInfo;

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
#[derive(Debug, Clone, Default)]
pub struct ManagedFileQuery {
    /// Trusted Gateway provenance, never taken from the public list request.
    pub remote: bool,
    pub request: talos_types::FileListRequest,
}

/// Resolved by Service on the owning Computer, never accepted on the wire.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct ArtifactDestination {
    pub owner: String,
    pub session_id: String,
    pub generation: i64,
    pub project_id: Option<String>,
    pub agent_id: Option<String>,
    pub workspace_id: String,
    pub namespace: String,
    pub provider_kind: String,
    pub native_provider: Option<String>,
    pub root_id: Option<String>,
}

pub struct ArtifactSubmission {
    pub caller: String,
    pub destination: ArtifactDestination,
    pub request: talos_types::ArtifactPublishRequest,
}

fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "The file's Computer is unavailable.",
    )
}

pub async fn read_range(
    environment: &(impl NodeEnvironment + ?Sized),
    scope: EnvironmentContext,
    id: &str,
    range: std::ops::Range<u64>,
    attachment: bool,
) -> TalosResult<FileContent> {
    let limit = range.end.saturating_sub(range.start);
    let part = environment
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
