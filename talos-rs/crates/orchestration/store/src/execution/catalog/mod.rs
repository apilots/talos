//! User-scoped resource details and activity on this Computer.
use super::*;
pub(super) mod session_list;

pub(in crate::execution) fn decode_session_settings(
    raw: &str,
) -> TalosResult<agent_protocol::SessionSettings> {
    decode(raw)
}

pub(in crate::execution) fn encode_initial_statistics(
    stats: &agent_protocol::SessionStatistics,
) -> TalosResult<String> {
    encode(stats)
}

pub(in crate::execution) fn initial_statistics(
    raw: Option<String>,
) -> TalosResult<agent_protocol::SessionStatistics> {
    raw.as_deref()
        .map(decode)
        .transpose()
        .map(Option::unwrap_or_default)
}
