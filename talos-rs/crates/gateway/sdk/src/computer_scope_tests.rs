use super::*;

#[tokio::test]
async fn product_http_preserves_typed_request_and_authenticated_computer_scope() {
    use axum::{routing::post, Json, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/v1/app/request",
        post(
            |headers: axum::http::HeaderMap,
             Json(params): Json<talos_app_protocol::requests::ClientRequestParams>| async move {
                assert_eq!(headers["authorization"], "Bearer private-token");
                assert_eq!(headers["x-talos-computer"], "computer-a");
                use talos_app_protocol::requests::ClientRequestParams;
                let data = match params {
                    ClientRequestParams::ModelList(_) => {
                        serde_json::json!({"source":"cloud-product"})
                    }
                    ClientRequestParams::SwarmBoardList(request) => {
                        assert_eq!(request.session_id, "source");
                        assert_eq!(request.task_id, "task");
                        assert_eq!(request.page.after_seq, Some(6));
                        serde_json::json!({"posts":[],"latestSeq":6,"hasMore":false})
                    }
                    _ => panic!("unexpected product request"),
                };
                Json(serde_json::json!({"status":"success","data":data}))
            },
        ),
    );
    let task = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let mut client = AppServerClient::connect_computer_http(
        &endpoint,
        "private-token".into(),
        "computer-a".into(),
        None,
    )
    .unwrap();
    let value = client
        .request_value("model/list", ModelListRequest::default())
        .await
        .unwrap();
    assert_eq!(value["source"], "cloud-product");
    let page = client
        .list_swarm_board(crate::SwarmBoardListRequest {
            session_id: "source".into(),
            task_id: "task".into(),
            page: talos_types::swarm::BoardPageRequest {
                after_seq: Some(6),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    assert_eq!(page.latest_seq, 6);
    task.abort();
}
