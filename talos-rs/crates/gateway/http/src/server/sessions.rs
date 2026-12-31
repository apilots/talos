use serde::Deserialize;

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct SessionHistoryQuery {
    #[serde(default)]
    passive: bool,
    sort: Option<talos_types::SessionHistorySort>,
    cursor: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct SessionGetQuery {
    #[serde(default)]
    passive: bool,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct SubagentsQuery {
    sides: Option<bool>,
    cursor: Option<String>,
    limit: Option<usize>,
}

gateway_http_handlers! {
    query pub(super) count_sessions_handler => count_sessions;
    product_query pub(super) list_sessions_handler => list_sessions;
    path_query_fields pub(super) get_session_handler => get_session [SessionGetQuery, session_id, passive];
    path_json pub(super) patch_session_handler => patch_session [session_id];
    path pub(super) close_session_handler => close_session [session_id];
    path pub(super) delete_session_handler => delete_session [session_id];
    path pub(super) compact_session_handler => compact_session [session_id];
    path pub(super) clear_session_handler => clear_session [session_id];
    path pub(super) rebuild_session_view_handler => rebuild_session_view [session_id];
    path_request_field pub(super) session_activity_handler => session_activity [session_id, action, talos_types::SessionActivityAction];
    path_query_fields pub(super) session_subagents_handler => get_session_subagents [SubagentsQuery, session_id, cursor, limit, sides];
    path_query_fields pub(super) get_session_history_handler => get_session_history [SessionHistoryQuery, session_id, passive, sort, cursor, limit];
    path_json_match pub(super) session_side_chat_handler => session_side_chat [session_id, "Session identity does not match the route."];
    path_json_match pub(super) send_session_message_handler => send_session_message [session_id, "Session identity does not match the route."];
    path_json_match pub(super) fork_session_handler => fork_session [session_id, "Fork Session identity does not match the route."];
}

#[cfg(test)]
#[path = "sessions_tests.rs"]
mod tests;
