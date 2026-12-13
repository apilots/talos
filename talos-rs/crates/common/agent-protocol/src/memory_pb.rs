//! Lossless wire projections of the existing talos-memory domain objects.
use agent_pb as pb;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_memory::*;

pub(crate) fn invalid() -> TalosError {
    TalosError::new(ErrorCode::InvalidRequest, "Invalid Agent memory payload")
}
fn source<E: std::error::Error + Send + Sync + 'static>(error: E) -> TalosError {
    TalosError::from_source(
        ErrorCode::InvalidRequest,
        "Invalid Agent memory payload",
        error,
    )
}

pub fn encode_snapshot(
    snapshot: UserWorkspaceMemorySnapshot,
) -> TalosResult<pb::WorkspaceMemorySnapshot> {
    use pb::workspace_memory_snapshot::State;
    let state = match snapshot {
        UserWorkspaceMemorySnapshot::Missing { template } => {
            State::MissingTemplate(template.render().map_err(source)?)
        }
        UserWorkspaceMemorySnapshot::Valid {
            raw_content,
            updated_at,
            version_token,
            ..
        } => State::Valid(pb::WorkspaceMemoryFile {
            content: raw_content,
            updated_at,
            version_token,
        }),
        UserWorkspaceMemorySnapshot::Invalid {
            raw_content,
            updated_at,
            version_token,
            diagnostic,
        } => State::Invalid(pb::InvalidWorkspaceMemoryFile {
            file: Some(pb::WorkspaceMemoryFile {
                content: raw_content,
                updated_at,
                version_token,
            }),
            diagnostic,
        }),
    };
    Ok(pb::WorkspaceMemorySnapshot { state: Some(state) })
}
pub fn decode_snapshot(
    value: pb::WorkspaceMemorySnapshot,
) -> TalosResult<UserWorkspaceMemorySnapshot> {
    use pb::workspace_memory_snapshot::State;
    Ok(match value.state.ok_or_else(invalid)? {
        State::MissingTemplate(content) => UserWorkspaceMemorySnapshot::Missing {
            template: UserWorkspaceMemoryDocument::parse(&content).map_err(source)?,
        },
        State::Valid(file) => UserWorkspaceMemorySnapshot::Valid {
            document: UserWorkspaceMemoryDocument::parse(&file.content).map_err(source)?,
            raw_content: file.content,
            updated_at: file.updated_at,
            version_token: file.version_token,
        },
        State::Invalid(value) => {
            let file = value.file.ok_or_else(invalid)?;
            UserWorkspaceMemorySnapshot::Invalid {
                raw_content: file.content,
                updated_at: file.updated_at,
                version_token: file.version_token,
                diagnostic: value.diagnostic,
            }
        }
    })
}

pub(crate) fn validate_entry(entry: &UserWorkspaceMemoryEntry) -> TalosResult<()> {
    entry.validate().map_err(source)
}
pub use crate::generated_pb_codecs::{
    decode_memory_update as decode_update, encode_memory_update_infallible as encode_update,
};
pub(crate) fn validate_update(value: &UserWorkspaceMemoryUpdate) -> TalosResult<()> {
    value.validate().map_err(source)
}
