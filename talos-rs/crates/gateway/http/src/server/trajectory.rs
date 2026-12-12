//! Typed HTTP projection of the shared Session trajectory Service operations.

gateway_http_handlers! {
    no_arg pub(super) trajectory_capabilities => trajectory_capabilities;
    json pub(super) read_turn_trajectory => read_turn_trajectory;
    json pub(super) read_request_trajectory => read_request_trajectory;
    json pub(super) read_tool_trajectory => read_tool_trajectory;
    json pub(super) read_trajectory_payload => read_trajectory_payload;
}
