//! Public Swarm team coordination operations use the original authenticated Gateway.

use std::sync::Arc;

use axum::routing::post;

use super::state::HttpApiState;

gateway_http_handlers! {
    json pub(super) start_swarm_handler => start_swarm;
    json pub(super) confirm_swarm_handler => confirm_swarm;
    json pub(super) list_session_swarms_handler => list_session_swarms;
    json pub(super) get_swarm_handler => get_swarm;
    json pub(super) list_swarm_board_handler => list_swarm_board;
    json pub(super) message_swarm_member_handler => message_swarm_member;
    json pub(super) switch_swarm_member_model_handler => switch_swarm_member_model;
    json pub(super) cancel_swarm_handler => cancel_swarm;
    json pub(super) resume_swarm_handler => resume_swarm;
}

pub(super) fn routes() -> axum::Router<Arc<HttpApiState>> {
    axum::Router::new()
        .route("/v1/swarm/start", post(start_swarm_handler))
        .route("/v1/swarm/confirm", post(confirm_swarm_handler))
        .route("/v1/swarm/list", post(list_session_swarms_handler))
        .route("/v1/swarm/get", post(get_swarm_handler))
        .route("/v1/swarm/board/list", post(list_swarm_board_handler))
        .route(
            "/v1/swarm/message-member",
            post(message_swarm_member_handler),
        )
        .route(
            "/v1/swarm/member/model",
            post(switch_swarm_member_model_handler),
        )
        .route("/v1/swarm/cancel", post(cancel_swarm_handler))
        .route("/v1/swarm/resume", post(resume_swarm_handler))
}
