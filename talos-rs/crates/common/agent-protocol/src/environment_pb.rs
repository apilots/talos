//! Projections of the existing environment DTOs; no JSON business envelopes.
pub use crate::desktop_pb::{
    decode_desktop_open_params, decode_desktop_open_result, encode_desktop_open_params,
    encode_desktop_open_result,
};
pub use crate::environment_agents_pb::*;
pub use crate::environment_browser_pb::*;
pub use crate::environment_config_pb::*;
pub use crate::environment_docs_pb::*;
pub use crate::environment_memory_pb::*;
pub use crate::environment_plugin_changes_pb::*;
pub use crate::environment_plugins_pb::*;
#[path = "environment_session_pb.rs"]
mod session;
pub use crate::environment_skills_pb::*;
pub use session::*;
#[path = "environment_worktree_pb.rs"]
mod worktree;
use crate::{harness_pb, WorkerEnvironmentContext};
use agent_pb as pb;
use std::path::PathBuf;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::*;
pub use worktree::{
    decode_git_checkout_result, decode_worktree_binding, decode_worktree_placement,
    encode_git_checkout_result, encode_worktree_binding, encode_worktree_placement,
};

pub fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Worker environment RPC payload is invalid",
    )
}
pub fn path(value: PathBuf) -> TalosResult<String> {
    value.into_os_string().into_string().map_err(|_| invalid())
}
pub fn encode_context(value: WorkerEnvironmentContext) -> pb::WorkerEnvironmentContext {
    pb::WorkerEnvironmentContext {
        user_id: value.user_id,
        username: value.username,
        workspace_id: value.workspace_id,
    }
}
pub fn decode_context(
    value: Option<pb::WorkerEnvironmentContext>,
) -> TalosResult<WorkerEnvironmentContext> {
    let value = value.ok_or_else(invalid)?;
    if value.user_id.trim().is_empty()
        || value
            .workspace_id
            .as_ref()
            .is_some_and(|id| id.trim().is_empty())
    {
        return Err(invalid());
    }
    Ok(WorkerEnvironmentContext {
        user_id: value.user_id,
        username: value.username,
        workspace_id: value.workspace_id,
    })
}
pub fn encode_workspace(value: WorkspaceInfoResponse) -> TalosResult<pb::WorkspaceInfo> {
    Ok(pb::WorkspaceInfo {
        workspace_id: value.workspace_id,
        root_prefix: value.root_prefix,
        user_workspace_dir: value.user_workspace_dir,
    })
}
pub fn decode_workspace(value: pb::WorkspaceInfo) -> TalosResult<WorkspaceInfoResponse> {
    if value.workspace_id.trim().is_empty()
        || value.root_prefix.is_empty()
        || value.user_workspace_dir.is_empty()
    {
        return Err(invalid());
    }
    Ok(WorkspaceInfoResponse {
        workspace_id: value.workspace_id,
        root_prefix: value.root_prefix,
        user_workspace_dir: value.user_workspace_dir,
    })
}
pub fn encode_catalog(value: ModelListResponse) -> TalosResult<pb::ModelCatalog> {
    Ok(pb::ModelCatalog {
        agent_capabilities: value
            .agent_capabilities
            .map(|c| pb::AgentSessionCapabilities {
                dynamic_input: c.dynamic_input,
                background_work: c.background_work,
                native_history: c.native_history,
                account_status: c.account_status,
            }),
        agent_input: value
            .agent_input
            .into_iter()
            .map(harness_pb::encode_input_kind)
            .collect(),
        agent_options: value
            .agent_options
            .into_iter()
            .map(|option| pb::AgentConfigOption {
                id: option.id,
                name: option.name,
                category: option.category,
                description: option.description,
                current: Some(harness_pb::encode_config_value(option.current)),
                choices: option
                    .choices
                    .into_iter()
                    .map(|choice| pb::AgentConfigChoice {
                        name: choice.name,
                        value: choice.value,
                        description: choice.description,
                        group: choice.group,
                        group_id: choice.group_id,
                    })
                    .collect(),
            })
            .collect(),
        models: value
            .models
            .into_iter()
            .map(harness_pb::encode_model)
            .collect(),
        default_model_selection: Some(harness_pb::encode_model_selection(
            value.default_model_selection,
        )),
    })
}
pub fn decode_catalog(value: pb::ModelCatalog) -> TalosResult<ModelListResponse> {
    Ok(ModelListResponse {
        agent_capabilities: value.agent_capabilities.map(|c| AgentSessionCapabilities {
            dynamic_input: c.dynamic_input,
            background_work: c.background_work,
            native_history: c.native_history,
            account_status: c.account_status,
        }),
        agent_input: value
            .agent_input
            .into_iter()
            .map(harness_pb::decode_input_kind)
            .collect::<TalosResult<_>>()?,
        agent_options: value
            .agent_options
            .into_iter()
            .map(|option| {
                Ok(AgentConfigOption {
                    id: option.id,
                    name: option.name,
                    category: option.category,
                    description: option.description,
                    current: harness_pb::decode_config_value(option.current.ok_or_else(invalid)?)?,
                    choices: option
                        .choices
                        .into_iter()
                        .map(|choice| AgentConfigChoice {
                            name: choice.name,
                            value: choice.value,
                            description: choice.description,
                            group: choice.group,
                            group_id: choice.group_id,
                        })
                        .collect(),
                })
            })
            .collect::<TalosResult<_>>()?,
        models: value
            .models
            .into_iter()
            .map(|model| harness_pb::decode_model(Some(model)))
            .collect::<TalosResult<_>>()?,
        default_model_selection: harness_pb::decode_model_selection(value.default_model_selection)?,
    })
}
pub fn encode_read(value: FsDirectoryReadRequest) -> TalosResult<pb::DirectoryReadParams> {
    Ok(pb::DirectoryReadParams {
        path: value.path.map(path).transpose()?,
    })
}
pub fn decode_read(value: Option<pb::DirectoryReadParams>) -> TalosResult<FsDirectoryReadRequest> {
    Ok(FsDirectoryReadRequest {
        wake_if_sleeping: None,
        node_id: None,
        path: value.ok_or_else(invalid)?.path.map(PathBuf::from),
    })
}
pub fn encode_create(value: FsDirectoryCreateRequest) -> TalosResult<pb::DirectoryCreateParams> {
    Ok(pb::DirectoryCreateParams {
        parent: path(value.parent)?,
        name: value.name,
    })
}
pub fn decode_create(
    value: Option<pb::DirectoryCreateParams>,
) -> TalosResult<FsDirectoryCreateRequest> {
    let value = value.ok_or_else(invalid)?;
    Ok(FsDirectoryCreateRequest {
        node_id: None,
        parent: value.parent.into(),
        name: value.name,
    })
}
pub fn encode_directory(value: FsDirectorySnapshot) -> TalosResult<pb::DirectorySnapshot> {
    Ok(pb::DirectorySnapshot {
        path: path(value.path)?,
        parent: value.parent.map(path).transpose()?,
        readable: value.readable,
        writable: value.writable,
        entries: value
            .entries
            .into_iter()
            .map(|entry| {
                Ok(pb::DirectoryEntry {
                    name: entry.name,
                    path: path(entry.path)?,
                    kind: match entry.kind {
                        FsEntryKind::Directory => pb::FsEntryKind::Directory as i32,
                    },
                    readable: entry.readable,
                    writable: entry.writable,
                    hidden: entry.hidden,
                    is_symlink: entry.is_symlink,
                })
            })
            .collect::<TalosResult<_>>()?,
    })
}
pub fn decode_directory(value: pb::DirectorySnapshot) -> TalosResult<FsDirectorySnapshot> {
    Ok(FsDirectorySnapshot {
        path: value.path.into(),
        parent: value.parent.map(PathBuf::from),
        readable: value.readable,
        writable: value.writable,
        entries: value
            .entries
            .into_iter()
            .map(|entry| {
                Ok(FsDirectoryEntry {
                    name: entry.name,
                    path: entry.path.into(),
                    kind: match pb::FsEntryKind::try_from(entry.kind) {
                        Ok(pb::FsEntryKind::Directory) => FsEntryKind::Directory,
                        _ => return Err(invalid()),
                    },
                    readable: entry.readable,
                    writable: entry.writable,
                    hidden: entry.hidden,
                    is_symlink: entry.is_symlink,
                })
            })
            .collect::<TalosResult<_>>()?,
    })
}
pub fn encode_created(value: FsDirectoryCreateResponse) -> TalosResult<pb::DirectoryCreated> {
    Ok(pb::DirectoryCreated {
        path: path(value.path)?,
    })
}
pub fn decode_created(value: pb::DirectoryCreated) -> TalosResult<FsDirectoryCreateResponse> {
    Ok(FsDirectoryCreateResponse {
        path: value.path.into(),
    })
}
pub fn encode_validated(value: PathBuf) -> TalosResult<pb::ValidatedDirectory> {
    Ok(pb::ValidatedDirectory {
        directory: path(value)?,
    })
}
pub fn decode_validated(value: pb::ValidatedDirectory) -> TalosResult<PathBuf> {
    Ok(value.directory.into())
}
pub fn directory(value: Option<pb::ProjectDirectoryParams>) -> TalosResult<PathBuf> {
    Ok(value.ok_or_else(invalid)?.directory.into())
}
pub fn encode_status(value: ProjectStatus) -> TalosResult<pb::ProjectDirectoryStatus> {
    Ok(pb::ProjectDirectoryStatus {
        state: match value.state {
            ProjectStatusState::Available => pb::ProjectDirectoryState::Available,
            ProjectStatusState::Missing => pb::ProjectDirectoryState::Missing,
            ProjectStatusState::NotDirectory => pb::ProjectDirectoryState::NotDirectory,
            ProjectStatusState::NodeUnavailable => pb::ProjectDirectoryState::NodeUnavailable,
            ProjectStatusState::PermissionDenied => pb::ProjectDirectoryState::PermissionDenied,
        } as i32,
        reason: value.reason.map(|reason| match reason {
            ProjectUnavailableReason::PathNotFound => pb::ProjectDirectoryReason::PathNotFound,
            ProjectUnavailableReason::NotDirectory => pb::ProjectDirectoryReason::NotDirectory,
            ProjectUnavailableReason::NodeUnavailable => {
                pb::ProjectDirectoryReason::NodeUnavailable
            }
            ProjectUnavailableReason::PermissionDenied => {
                pb::ProjectDirectoryReason::PermissionDenied
            }
        } as i32),
    })
}
pub fn decode_status(value: pb::ProjectDirectoryStatus) -> TalosResult<ProjectStatus> {
    Ok(ProjectStatus {
        state: match pb::ProjectDirectoryState::try_from(value.state) {
            Ok(pb::ProjectDirectoryState::NodeUnavailable) => ProjectStatusState::NodeUnavailable,
            Ok(pb::ProjectDirectoryState::Available) => ProjectStatusState::Available,
            Ok(pb::ProjectDirectoryState::Missing) => ProjectStatusState::Missing,
            Ok(pb::ProjectDirectoryState::NotDirectory) => ProjectStatusState::NotDirectory,
            Ok(pb::ProjectDirectoryState::PermissionDenied) => ProjectStatusState::PermissionDenied,
            _ => return Err(invalid()),
        },
        reason: value
            .reason
            .map(
                |reason| match pb::ProjectDirectoryReason::try_from(reason) {
                    Ok(pb::ProjectDirectoryReason::NodeUnavailable) => {
                        Ok(ProjectUnavailableReason::NodeUnavailable)
                    }
                    Ok(pb::ProjectDirectoryReason::PathNotFound) => {
                        Ok(ProjectUnavailableReason::PathNotFound)
                    }
                    Ok(pb::ProjectDirectoryReason::NotDirectory) => {
                        Ok(ProjectUnavailableReason::NotDirectory)
                    }
                    Ok(pb::ProjectDirectoryReason::PermissionDenied) => {
                        Ok(ProjectUnavailableReason::PermissionDenied)
                    }
                    _ => Err(invalid()),
                },
            )
            .transpose()?,
    })
}

pub use super::environment_oauth_pb::*;

pub fn encode_preview_read(
    value: talos_types::WorkerPreviewRequest,
) -> TalosResult<pb::PreviewOperation> {
    use pb::preview_operation::Operation;
    use talos_types::WorkerPreviewRequest as Request;
    Ok(pb::PreviewOperation {
        operation: Some(match value {
            Request::Open {
                root,
                path: value,
                expires_at,
            } => Operation::Open(pb::PreviewOpenParams {
                root: path(root)?,
                path: path(value)?,
                expires_at,
            }),
            Request::OpenFile {
                metadata,
                expires_at,
                max_bytes,
            } => Operation::OpenFile(pb::PreviewOpenFileParams {
                metadata: Some(encode_preview_metadata(metadata)),
                expires_at,
                max_bytes,
            }),
            Request::Write {
                handle,
                offset,
                data,
            } => Operation::Write(pb::PreviewWriteParams {
                handle,
                offset,
                data: data.to_vec(),
            }),
            Request::PrepareDocument { handle, max_bytes } => {
                Operation::PrepareDocument(pb::PreviewPrepareDocumentParams { handle, max_bytes })
            }
            Request::Read {
                handle,
                path: value,
                offset,
                limit,
            } => Operation::Read(pb::PreviewReadParams {
                handle,
                path: path(value)?,
                offset,
                limit,
            }),
            Request::Close { handle } => Operation::Close(handle),
        }),
    })
}
pub fn decode_preview_read(
    value: Option<pb::PreviewOperation>,
) -> TalosResult<talos_types::WorkerPreviewRequest> {
    use pb::preview_operation::Operation;
    use talos_types::WorkerPreviewRequest as Request;
    Ok(match value.and_then(|v| v.operation).ok_or_else(invalid)? {
        Operation::Open(v) => Request::Open {
            root: v.root.into(),
            path: v.path.into(),
            expires_at: v.expires_at,
        },
        Operation::OpenFile(v) => Request::OpenFile {
            metadata: decode_preview_metadata(v.metadata)?,
            expires_at: v.expires_at,
            max_bytes: v.max_bytes,
        },
        Operation::Write(v) => Request::Write {
            handle: v.handle,
            offset: v.offset,
            data: v.data.into(),
        },
        Operation::PrepareDocument(v) => Request::PrepareDocument {
            handle: v.handle,
            max_bytes: v.max_bytes,
        },
        Operation::Read(v) => Request::Read {
            handle: v.handle,
            path: v.path.into(),
            offset: v.offset,
            limit: v.limit,
        },
        Operation::Close(handle) => Request::Close { handle },
    })
}
fn encode_preview_metadata(value: talos_types::FilePreviewMetadata) -> pb::PreviewMetadata {
    pb::PreviewMetadata {
        name: value.name,
        mime_type: value.mime_type,
        size_bytes: value.size_bytes,
    }
}
fn decode_preview_metadata(
    value: Option<pb::PreviewMetadata>,
) -> TalosResult<talos_types::FilePreviewMetadata> {
    let v = value.ok_or_else(invalid)?;
    Ok(talos_types::FilePreviewMetadata {
        name: v.name,
        mime_type: v.mime_type,
        size_bytes: v.size_bytes,
    })
}
pub fn encode_preview_content(
    value: talos_types::WorkerPreviewResponse,
) -> TalosResult<pb::PreviewResult> {
    use pb::preview_result::Result;
    use talos_types::WorkerPreviewResponse as Response;
    Ok(pb::PreviewResult {
        result: Some(match value {
            Response::Opened {
                handle,
                resource_path,
                metadata,
            } => Result::Opened(pb::PreviewOpened {
                handle,
                resource_path,
                metadata: Some(encode_preview_metadata(metadata)),
            }),
            Response::Content(v) => Result::Content(pb::PreviewContent {
                metadata: Some(encode_preview_metadata(v.metadata)),
                offset: v.offset,
                data: v.data.to_vec(),
            }),
            Response::Written => Result::Written(pb::Empty {}),
            Response::Document(document) => Result::Document(encode_preview_document(document)),
            Response::Closed => Result::Closed(pb::Empty {}),
        }),
    })
}
pub fn decode_preview_content(
    value: pb::PreviewResult,
) -> TalosResult<talos_types::WorkerPreviewResponse> {
    use pb::preview_result::Result;
    use talos_types::WorkerPreviewResponse as Response;
    Ok(match value.result.ok_or_else(invalid)? {
        Result::Opened(v) => Response::Opened {
            handle: v.handle,
            resource_path: v.resource_path,
            metadata: decode_preview_metadata(v.metadata)?,
        },
        Result::Content(v) => Response::Content(talos_types::FilePreviewBytes {
            metadata: decode_preview_metadata(v.metadata)?,
            offset: v.offset,
            data: v.data.into(),
        }),
        Result::Written(_) => Response::Written,
        Result::Document(document) => Response::Document(decode_preview_document(document)?),
        Result::Closed(_) => Response::Closed,
    })
}

fn encode_preview_document(document: FilePreviewDocument) -> pb::PreviewDocument {
    use pb::preview_document::Result;
    use pb::PreviewDocumentUnavailable as Unavailable;
    pb::PreviewDocument {
        result: Some(match document {
            FilePreviewDocument::Pdf { resource_path } => Result::Pdf(resource_path),
            FilePreviewDocument::Unavailable { reason } => Result::Unavailable(match reason {
                FilePreviewDocumentUnavailable::ConverterUnavailable => {
                    Unavailable::ConverterUnavailable
                }
                FilePreviewDocumentUnavailable::ConversionFailed => Unavailable::ConversionFailed,
                FilePreviewDocumentUnavailable::TooLarge => Unavailable::TooLarge,
            }
                as i32),
        }),
    }
}
fn decode_preview_document(document: pb::PreviewDocument) -> TalosResult<FilePreviewDocument> {
    use pb::preview_document::Result;
    use pb::PreviewDocumentUnavailable as Unavailable;
    Ok(match document.result.ok_or_else(invalid)? {
        Result::Pdf(resource_path) => FilePreviewDocument::Pdf { resource_path },
        Result::Unavailable(reason) => FilePreviewDocument::Unavailable {
            reason: match Unavailable::try_from(reason).map_err(|_| invalid())? {
                Unavailable::ConverterUnavailable => {
                    FilePreviewDocumentUnavailable::ConverterUnavailable
                }
                Unavailable::ConversionFailed => FilePreviewDocumentUnavailable::ConversionFailed,
                Unavailable::TooLarge => FilePreviewDocumentUnavailable::TooLarge,
                Unavailable::Unspecified => return Err(invalid()),
            },
        },
    })
}
#[cfg(test)]
#[path = "environment_pb_tests.rs"]
mod tests;
