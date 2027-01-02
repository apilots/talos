//! Bind exact wire bytes, including multipart boundaries and partial reads.
//! Keep a computer grant disjoint from every session-scoped read grant.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use sha2::{Digest, Sha256};

use super::{validate_operations, RouteContractError, RouteOperation};

pub const COMPUTER_REQUEST_TARGET: &str = "@computer";

pub(super) fn validate_product_scope(
    target: &str,
    operations: &[RouteOperation],
) -> Result<(), RouteContractError> {
    validate_operations(operations)?;
    if operations.contains(&RouteOperation::ComputerRequest) {
        if operations.len() == 1 && target == COMPUTER_REQUEST_TARGET {
            return Ok(());
        }
    } else if target != COMPUTER_REQUEST_TARGET {
        return Ok(());
    }
    Err(RouteContractError::InvalidV1Shape(
        "Invalid operation scope.",
    ))
}

pub fn computer_request_binding(
    method: &str,
    path_and_query: &str,
    body: &[u8],
    content_type: &str,
    range: &str,
) -> String {
    let mut digest = Sha256::new();
    for bytes in [
        method.as_bytes(),
        path_and_query.as_bytes(),
        body,
        content_type.trim().as_bytes(),
        range.trim().as_bytes(),
    ] {
        digest.update((bytes.len() as u64).to_be_bytes());
        digest.update(bytes);
    }
    format!("v2:{}", URL_SAFE_NO_PAD.encode(digest.finalize()))
}

pub fn native_request_transcript(
    computer_id: &str,
    device_key_id: &str,
    issued_at: i64,
    nonce: &str,
    binding: &str,
) -> String {
    format!("talos-native-v2\n{computer_id}\n{device_key_id}\n{issued_at}\n{nonce}\n{binding}")
}
