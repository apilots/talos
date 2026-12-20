//! Typed projection of Worker-owned Dream execution and product consumption positions.

use crate::generated_pb_codecs::{
    decode_dream_memory_cursor as decode_cursor,
    encode_dream_memory_cursor_infallible as encode_cursor,
};

use crate::{dream::*, harness_pb};
use agent_pb as pb;
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(crate) fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Dream Memory execution data is invalid.",
    )
}
pub(crate) fn validate_cursor(value: &DreamMemoryCursor) -> TalosResult<()> {
    if value.offset < 0 {
        return Err(invalid());
    }
    Ok(())
}
pub fn encode_params(value: DreamMemoryParams) -> pb::DreamMemoryParams {
    pb::DreamMemoryParams {
        context: Some(harness_pb::encode_session_context(value.session)),
        after_cursor: value.after_cursor.map(encode_cursor),
        managed: value.managed,
        acknowledge: value.acknowledge,
    }
}
pub fn decode_params(
    value: Option<pb::DreamMemoryParams>,
    config: &talos_config::Config,
) -> TalosResult<DreamMemoryParams> {
    let value = value.ok_or_else(invalid)?;
    Ok(DreamMemoryParams {
        session: harness_pb::decode_session_context(value.context, config)?,
        after_cursor: value.after_cursor.map(decode_cursor).transpose()?,
        managed: value.managed,
        acknowledge: value.acknowledge,
    })
}
pub use crate::generated_pb_codecs::{
    decode_dream_memory_result as decode_result,
    encode_dream_memory_result_infallible as encode_result,
};

#[cfg(test)]
#[path = "dream_pb_tests.rs"]
mod tests;
