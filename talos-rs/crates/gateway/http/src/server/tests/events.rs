use super::*;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessageBlockDelta, AgentMessageBlockDeltaContent,
    AgentStopReason, AgentTurnCompleted, AgentTurnRef, AgentTurnStarted,
};

pub(super) async fn timeline_ids(state: &HttpApiState) -> Vec<String> {
    state
        .app
        .recover_timeline(
            &talos_service::Actor::regular("static-token"),
            talos_types::RecoverTimelineRequest {
                session_id: "mock-session".into(),
                after_event_id: None,
                replay_limit: Some(64),
            },
        )
        .await
        .unwrap()
        .replay
        .events
        .iter()
        .map(|event| format!("ev_{:020}", event.event_seq))
        .collect()
}

pub(super) fn turn_started(turn_id: &str) -> AgentEvent {
    AgentEvent {
        identity: AgentTurnRef::new("mock-session", turn_id),
        sequence: 1,
        occurred_at: 1,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    }
}

fn text_delta(turn_id: &str, sequence: u64, text: &str) -> AgentEvent {
    AgentEvent {
        identity: AgentTurnRef::new("mock-session", turn_id),
        sequence,
        occurred_at: 2,
        payload: AgentEventPayload::MessageBlockDelta(AgentMessageBlockDelta {
            message_id: format!("message-{turn_id}"),
            block_id: "assistant-1".to_string(),
            delta: AgentMessageBlockDeltaContent::Text(text.to_string()),
        }),
    }
}

fn turn_completed(turn_id: &str, sequence: u64) -> AgentEvent {
    AgentEvent {
        identity: AgentTurnRef::new("mock-session", turn_id),
        sequence,
        occurred_at: 3,
        payload: AgentEventPayload::TurnCompleted(AgentTurnCompleted {
            stop_reason: AgentStopReason::EndTurn,
        }),
    }
}

#[tokio::test]
async fn test_subscribe_timeline_events_exposes_subscription_closed() {
    let state = test_state(false).await;
    let app = test_router(state);

    let resp = get_response(app, "/v1/sessions/mock-session/events?close_when_idle=true").await;

    assert_eq!(resp.status(), StatusCode::OK);
    assert_sse_headers(&resp);
    let body = axum::body::to_bytes(resp.into_body(), 4096)
        .await
        .expect("event body should be readable");
    let body_text = String::from_utf8_lossy(&body);
    assert!(body_text.contains("event: subscription/terminated"));
    assert!(body_text.contains(r#""reason":"completed""#));
}

fn assert_sse_headers(resp: &axum::response::Response) {
    let content_type = resp
        .headers()
        .get(axum::http::header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .expect("SSE response should include content-type");
    assert!(content_type.starts_with("text/event-stream"));
    assert_eq!(
        resp.headers()
            .get(axum::http::header::CACHE_CONTROL)
            .and_then(|value| value.to_str().ok()),
        Some("no-cache"),
    );
    assert_eq!(
        resp.headers()
            .get("x-accel-buffering")
            .and_then(|value| value.to_str().ok()),
        Some("no"),
    );
}

#[tokio::test]
async fn test_subscribe_timeline_events_replays_after_cursor() {
    let state = state_with_events(vec![
        turn_started("turn-1"),
        text_delta("turn-1", 2, "delta after reconnect"),
        turn_completed("turn-1", 3),
    ])
    .await;
    let ids = timeline_ids(&state).await;
    let cursor = ids[0].clone();
    let params = talos_types::RecoverTimelineRequest {
        session_id: "mock-session".into(),
        after_event_id: Some(cursor.clone()),
        replay_limit: Some(1),
    };
    let recovered: talos_agent_api::RecoverTimelineResponse = shared_get(
        &state,
        &format!("/v1/sessions/mock-session/timeline/recovery?after_event_id={cursor}&limit=1"),
        rpc_test_params!(recover_timeline, params),
    )
    .await;
    assert_eq!(recovered.replay.events.len(), 1);
    assert_eq!(
        format!("ev_{:020}", recovered.replay.events[0].event_seq),
        ids[1]
    );
    let resp = get_response(
        test_router(state),
        &format!("/v1/sessions/mock-session/events?after_event_id={cursor}&close_when_idle=true"),
    )
    .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("event body should be readable");
    let body_text = String::from_utf8_lossy(&body);
    assert!(body_text.contains("event: timeline/message/block/delta"));
    assert!(body_text.contains(&ids[1]));
    assert!(body_text.contains("delta after reconnect"));
    assert!(!body_text.contains("event: timeline/turn/started"));
}

async fn two_turns(text: &str) -> Arc<HttpApiState> {
    state_with_events(vec![
        turn_started("turn-1"),
        turn_completed("turn-1", 2),
        turn_started("turn-2"),
        text_delta("turn-2", 2, text),
        turn_completed("turn-2", 3),
    ])
    .await
}

#[tokio::test]
async fn test_subscribe_timeline_events_replay_continues_after_historical_terminal() {
    let state = two_turns("second turn output").await;
    let ids = timeline_ids(&state).await;
    let app = test_router(state);
    let resp = get_response(app, "/v1/sessions/mock-session/events?close_when_idle=true").await;

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("event body should be readable");
    let body_text = String::from_utf8_lossy(&body);
    assert!(body_text.contains("event: timeline/turn/completed"));
    assert!(body_text.contains(&ids[3]));
    assert!(body_text.contains("second turn output"));
}

#[tokio::test]
async fn test_subscribe_timeline_events_filters_replay_by_turn() {
    let state = two_turns("target turn output").await;
    let ids = timeline_ids(&state).await;
    let app = test_router(state);
    let resp = get_response(
        app,
        "/v1/sessions/mock-session/events?turn_id=turn-2&close_when_idle=true",
    )
    .await;

    let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
        .await
        .expect("event body should be readable");
    let body_text = String::from_utf8_lossy(&body);
    assert!(body_text.contains(&ids[3]));
    assert!(body_text.contains(&ids[4]));
    assert!(body_text.contains("target turn output"));
    assert!(!body_text.contains(&ids[1]));
}

#[tokio::test]
async fn test_direct_self_hosted_http_and_sse_remain_usable() {
    let state = two_turns("direct self-hosted sse").await;
    let server = HttpServer::new(
        state.gateway.clone(),
        state.app.clone(),
        state.event_service.clone(),
        state.auth_service.clone(),
        test_config(),
        "127.0.0.1",
        0,
    );

    let http_resp = server
        .router()
        .oneshot(
            Request::builder()
                .uri("/v1/sessions")
                .header(axum::http::header::AUTHORIZATION, "Bearer static-token")
                .header(axum::http::header::ORIGIN, "http://localhost:5173")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(http_resp.status(), StatusCode::OK);

    let sse_resp = server
        .router()
        .oneshot(
            Request::builder()
                .uri("/v1/sessions/mock-session/events?close_when_idle=true")
                .header(axum::http::header::AUTHORIZATION, "Bearer static-token")
                .header(axum::http::header::ORIGIN, "http://localhost:5173")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sse_resp.status(), StatusCode::OK);
    assert_sse_headers(&sse_resp);
    let body = axum::body::to_bytes(sse_resp.into_body(), usize::MAX)
        .await
        .unwrap();
    assert!(String::from_utf8_lossy(&body).contains("direct self-hosted sse"));
}

#[tokio::test]
async fn local_count_and_timeline_share_visibility_and_replay_across_adapters() {
    use talos_app_server::{AppServerApplication, TalosApplicationAdapter};
    use talos_error::ErrorCode;

    let state = two_turns("second turn").await;
    let owner = test_actor().0;
    let other = talos_service::Actor::regular("other");
    let gateway = &state.gateway;
    let adapter = TalosApplicationAdapter::new(gateway.clone(), 32);
    assert_eq!(gateway.local_session_count(&owner).await.unwrap(), 1);
    assert_eq!(gateway.local_session_count(&other).await.unwrap(), 0);
    for (actor, count) in [(&owner, 1), (&other, 0)] {
        assert_eq!(
            gateway
                .count_sessions(actor, Default::default())
                .await
                .unwrap(),
            talos_types::SessionCountResponse { count }
        );
    }
    let ids = timeline_ids(&state).await;
    let request = talos_types::SubscribeTimelineRequest {
        session_id: "mock-session".into(),
        turn_id: Some("turn-2".into()),
        since_event_id: Some(ids[2].clone()),
        replay_limit: Some(1),
        close_when_idle: Some(false),
        close_on_terminal: Some(false),
    };
    let denied = gateway
        .open_timeline_subscription(&other, request.clone())
        .await;
    assert!(matches!(denied, Err(error) if error.is_code(ErrorCode::ResourceNotFound)));
    let denied = adapter
        .subscribe_timeline_events(&other, request.clone())
        .await;
    assert!(matches!(denied, Err(error) if error.code == ErrorCode::ResourceNotFound));
    let native = gateway
        .open_timeline_subscription(&owner, request.clone())
        .await
        .unwrap();
    let rpc = adapter
        .subscribe_timeline_events(&owner, request)
        .await
        .unwrap();
    assert_ne!(native.subscription_id, rpc.subscription_id);
    assert_eq!(native.replay.events.len(), 1);
    assert_eq!(
        format!("ev_{:020}", native.replay.events[0].event_seq),
        ids[3]
    );
    assert_eq!(native.replay, rpc.replay);
    assert_eq!(
        native.response().high_water_mark_event_id,
        rpc.response().high_water_mark_event_id
    );
}
