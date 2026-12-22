//! Closed desktop-media projections; no endpoints, raw CDP or untyped control payloads.
pub use crate::generated_pb_codecs::{
    decode_desktop_reservation_infallible as decode_reservation,
    encode_desktop_binding as encode_binding, encode_desktop_open_params,
    encode_desktop_reservation_infallible as encode_reservation,
};

use crate::environment_pb::invalid;
use crate::generated_pb_codecs as gen;
use agent_pb as pb;
use talos_error::TalosResult;
use talos_types::{BrowserInputMode, DesktopStreamBinding, WorkerDesktopOpen};

pub fn validate_binding(value: &DesktopStreamBinding) -> TalosResult<()> {
    for id in [&value.stream_id, &value.viewer_id, &value.generation] {
        if uuid::Uuid::parse_str(id).is_err() {
            return Err(invalid());
        }
    }
    if value.target_id != "managed" {
        return Err(invalid());
    }
    match value.input_mode {
        BrowserInputMode::ReadOnly
            if value.controller_id.is_none() && value.input_epoch.is_none() =>
        {
            Ok(())
        }
        BrowserInputMode::Control
            if value
                .controller_id
                .as_ref()
                .is_some_and(|id| uuid::Uuid::parse_str(id).is_ok())
                && value
                    .input_epoch
                    .is_some_and(|epoch| epoch <= 9_007_199_254_740_991) =>
        {
            Ok(())
        }
        _ => Err(invalid()),
    }
}

pub(crate) fn validate_open_params(value: &WorkerDesktopOpen) -> TalosResult<()> {
    if uuid::Uuid::parse_str(&value.nonce).is_err() {
        return Err(invalid());
    }
    Ok(())
}

pub fn decode_binding(value: Option<pb::DesktopBinding>) -> TalosResult<DesktopStreamBinding> {
    gen::decode_desktop_binding(value.ok_or_else(invalid)?)
}

pub fn decode_desktop_open_params(
    value: Option<pb::WorkerDesktopOpenParams>,
) -> TalosResult<WorkerDesktopOpen> {
    gen::decode_desktop_open_params(value.ok_or_else(invalid)?)
}
