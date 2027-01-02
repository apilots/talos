//! Read bounded operator-owned files through a checked descriptor.
use std::path::Path;
use talos_error::{ErrorCode, TalosError, TalosResult};

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Route configuration requires an absolute path to a bounded, private, regular file owned by the service or root.",
    )
}

pub(crate) fn read(path: &Path, max_bytes: u64) -> TalosResult<String> {
    let bytes = talos_fs::read_bounded_owned_file(path, max_bytes, true).map_err(|_| invalid())?;
    String::from_utf8(bytes).map_err(|_| invalid())
}
