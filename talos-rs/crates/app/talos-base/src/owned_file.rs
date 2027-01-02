//! Bounded, owner-checked, symlink-safe enrollment material.
use std::path::Path;
use talos_error::{ErrorCode, TalosError, TalosResult};

const MAX_BYTES: u64 = 256 * 1024;

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Invalid or unsafe Computer enrollment file.",
    )
}

pub(crate) fn read_owned(path: &Path, private: bool) -> TalosResult<Vec<u8>> {
    talos_fs::read_bounded_owned_file(path, MAX_BYTES, private).map_err(|_| invalid())
}
