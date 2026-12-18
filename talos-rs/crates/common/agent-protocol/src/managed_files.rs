//! Private Manager transport for bounded file transfers.
use bytes::Bytes;
use talos_types::FileInfo;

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

pub const MAX_FILE_REFERENCES: usize = 256;

/// Empty references select the Worker's native Session journal. Non-empty
/// references select one bounded batch from an authorized foreign Session.
#[derive(Debug, Clone, Default)]
pub struct ManagedFileQuery {
    pub request: talos_types::FileListRequest,
    pub references: Vec<String>,
}
