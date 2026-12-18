use super::*;
use talos_agent_store::swarm::SwarmStore;
use talos_types::{
    SwarmBoardListRequest, SwarmBoardListResponse, SwarmCancelRequest, SwarmCancelResponse,
    SwarmGetRequest, SwarmGetResponse, SwarmListRequest, SwarmListResponse, SwarmResumeRequest,
    SwarmResumeResponse, SwarmStartRequest, SwarmStartResponse, SwarmStatus,
};

#[tokio::test]
async fn swarm_http_routes_dispatch_and_preserve_error_contract() {
    let state = test_state(false).await;
    let temp = tempfile::tempdir().unwrap();
    let storage = SwarmStore::open_worker_store(&temp.path().join("swarm.sqlite"))
        .await
        .unwrap();
    let swarm = talos_agent_swarm::SwarmService::new_executing(
        Arc::new(storage),
        "embedded".into(),
        state.app.embedded_swarm_ports(),
    )
    .unwrap();
    state.app.bind_embedded_swarm(&swarm).unwrap();

    let start_resp = post_json(
        test_router(state.clone()),
        "/v1/swarm/start",
        serde_json::to_string(&SwarmStartRequest {
            coordinator_session_id: "mock-session".into(),
            client_request_id: "http-req-1".into(),
            title: Some("HTTP Swarm".into()),
            objective: "Verify HTTP gateway routing".into(),
            max_concurrency: Some(2),
            budget: None,
        })
        .unwrap(),
        None,
    )
    .await;
    assert_eq!(start_resp.status(), StatusCode::OK);
    let started: SwarmStartResponse = response_success_json(start_resp).await;
    assert_eq!(started.swarm.status, SwarmStatus::PendingConfirmation);

    let list_resp = post_json(
        test_router(state.clone()),
        "/v1/swarm/list",
        serde_json::to_string(&SwarmListRequest {
            coordinator_session_id: "mock-session".into(),
        })
        .unwrap(),
        None,
    )
    .await;
    assert_eq!(list_resp.status(), StatusCode::OK);
    let listed: SwarmListResponse = response_success_json(list_resp).await;
    assert_eq!(listed.swarms.len(), 1);

    let get_resp = post_json(
        test_router(state.clone()),
        "/v1/swarm/get",
        serde_json::to_string(&SwarmGetRequest {
            coordinator_session_id: "mock-session".into(),
            swarm_id: started.swarm.swarm_id.clone(),
        })
        .unwrap(),
        None,
    )
    .await;
    assert_eq!(get_resp.status(), StatusCode::OK);
    let fetched: SwarmGetResponse = response_success_json(get_resp).await;
    assert_eq!(fetched.swarm.swarm_id, started.swarm.swarm_id);

    let unscoped = post_json(
        test_router(state.clone()),
        "/v1/swarm/get",
        serde_json::json!({ "swarmId": started.swarm.swarm_id }).to_string(),
        None,
    )
    .await;
    assert!(unscoped.status().is_client_error());

    let board_resp = post_json(
        test_router(state.clone()),
        "/v1/swarm/board/list",
        serde_json::to_string(&SwarmBoardListRequest {
            coordinator_session_id: "mock-session".into(),
            swarm_id: started.swarm.swarm_id.clone(),
            after_seq: None,
            before_seq: None,
            limit: Some(10),
            sender: None,
            recipient: None,
        })
        .unwrap(),
        None,
    )
    .await;
    assert_eq!(board_resp.status(), StatusCode::OK);
    let board: SwarmBoardListResponse = response_success_json(board_resp).await;
    assert_eq!(board.swarm_id, started.swarm.swarm_id);

    let cancel_resp = post_json(
        test_router(state.clone()),
        "/v1/swarm/cancel",
        serde_json::to_string(&SwarmCancelRequest {
            coordinator_session_id: "mock-session".into(),
            swarm_id: started.swarm.swarm_id.clone(),
            reason: Some("test complete".into()),
        })
        .unwrap(),
        None,
    )
    .await;
    assert_eq!(cancel_resp.status(), StatusCode::OK);
    let cancelled: SwarmCancelResponse = response_success_json(cancel_resp).await;
    assert_eq!(cancelled.swarm.status, SwarmStatus::Cancelled);

    let resume_resp = post_json(
        test_router(state.clone()),
        "/v1/swarm/resume",
        serde_json::to_string(&SwarmResumeRequest {
            coordinator_session_id: "mock-session".into(),
            swarm_id: started.swarm.swarm_id.clone(),
            title: None,
            objective: "Resumed via HTTP".into(),
            max_concurrency: None,
            budget: None,
        })
        .unwrap(),
        None,
    )
    .await;
    assert_eq!(resume_resp.status(), StatusCode::OK);
    let resumed: SwarmResumeResponse = response_success_json(resume_resp).await;
    assert_eq!(resumed.swarm.swarm_id, started.swarm.swarm_id);
    assert_eq!(resumed.swarm.objective, "Resumed via HTTP");
    assert_eq!(resumed.swarm.status, SwarmStatus::PendingConfirmation);
    assert!(resumed.resumed_seq >= 1);

    let missing_resp = post_json(
        test_router(state.clone()),
        "/v1/swarm/get",
        serde_json::to_string(&SwarmGetRequest {
            coordinator_session_id: "mock-session".into(),
            swarm_id: "missing-swarm".into(),
        })
        .unwrap(),
        None,
    )
    .await;
    assert_eq!(missing_resp.status(), StatusCode::NOT_FOUND);
    let err_json: Value = response_json(missing_resp).await;
    assert_eq!(err_json["error"]["code"], "resourceNotFound");
    swarm.shutdown().await;
}
