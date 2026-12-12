//! Authentication projection for the existing closed Worker request oneof.
use agent_pb as pb;

/// Worker ingress reads the original typed request credential and validates
/// it against the current registration lease before dispatch.
pub use crate::generated_pb_codecs::connection_auth as auth;

/// Whether this call uses control-plane priority admission headroom on Connect streams.
pub fn is_control_call(request: &pb::worker_rpc_call::Request) -> bool {
    crate::generated_is_control_call(request)
}
