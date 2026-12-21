//! Cold local admission with document initialization and remote registration unavailable.
use super::*;

#[tokio::test]
async fn offline_desktop_reads_its_own_session_without_falling_back_for_remote_products() {
    use serde_json::json;
    use talos_app_protocol::requests::ClientRequest;
    use talos_app_server::AppServerApplication;

    let fixture = DesktopFixture::new().await;
    let mut record = session_record();
    record.execution_node_id = "embedded".into();
    record.agent_id = fixture.runtime.worker.as_ref().unwrap().deployments()[0]
        .agent_id
        .clone();
    let model_selection =
        talos_types::resolve_default_model_selection(&fixture.config.llm).unwrap();
    fixture
        .runtime
        .session_store
        .insert_session_record(&record)
        .await
        .unwrap();
    fixture
        .runtime
        .worker
        .as_ref()
        .unwrap()
        .environment()
        .session_display(
            agent_protocol::WorkerEnvironmentContext {
                user_id: record.user_id.clone(),
                username: None,
                workspace_id: Some(record.workspace_id.clone()),
            },
            agent_protocol::SessionDisplayRequest {
                session_id: record.id.clone(),
                agent_id: record.agent_id.clone(),
                initial_title: record.title.clone(),
                settings: Some(agent_protocol::SessionSettings {
                    model_selection: Some(agent_protocol::harness_pb::encode_model_selection(
                        model_selection,
                    )),
                    ..Default::default()
                }),
                initial_statistics: Some(agent_protocol::SessionStatistics {
                    created_at: record.created_at,
                    last_activity: record.last_activity,
                    ..Default::default()
                }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    let actor = Actor::regular(&record.user_id)
        .with_user_type(UserType::Max)
        .with_access_token("offline");
    let mut host = fixture.host("Offline Desktop");
    host.config.cloud.agent_base_url = "file:///unavailable-control-plane".into();

    let request =
        ClientRequest::decode("session/get", Some(json!({"sessionId":record.id}))).unwrap();
    let response = host.dispatch(&actor, request).await.unwrap();
    assert_eq!(response.body["session"]["nodeId"], record.execution_node_id);
    let mut remote =
        ClientRequest::decode("session/get", Some(json!({"sessionId":record.id}))).unwrap();
    remote.computer_id = Some("remote-computer".into());
    assert!(
        host.dispatch(&actor, remote).await.is_err(),
        "Unavailable remote ownership must not read a matching local Session"
    );
    let history =
        ClientRequest::decode("session/history", Some(json!({"sessionId":record.id}))).unwrap();
    assert_eq!(
        host.dispatch(&actor, history).await.unwrap().body["data"],
        json!([])
    );

    let recovery =
        ClientRequest::decode("timeline/recover", Some(json!({"sessionId":record.id}))).unwrap();
    let replay = host.dispatch(&actor, recovery).await.unwrap().body;
    assert_eq!(replay["replay"]["events"], json!([]));

    let mut subscription = host
        .subscribe_timeline_events(
            &actor,
            serde_json::from_value(json!({
                "sessionId":record.id, "closeWhenIdle":true
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(
        matches!(subscription.events.recv().await, Some(talos_service::TimelineSubscriptionMessage::Closed(closed)) if closed.reason == talos_service::TimelineSubscriptionCloseReason::Completed)
    );

    let upload = ClientRequest::decode("file/upload", Some(json!({
        "request":{"filename":"offline.png","scope":{"type":"personal"},"tags":[],"metadata":{}},
        "dataBase64":"iVBORw0KGgo="
    }))).unwrap();
    let file = &host.dispatch(&actor, upload).await.unwrap().body["file"];
    let list = ClientRequest::decode("file/list", Some(json!({}))).unwrap();
    assert_eq!(
        host.dispatch(&actor, list).await.unwrap().body["data"],
        json!([file])
    );
    let params = json!({"fileId":file["fileId"]});
    let read = ClientRequest::decode("file/read", Some(params.clone())).unwrap();
    assert_eq!(
        host.dispatch(&actor, read).await.unwrap().body["file"],
        *file
    );
    let content = ClientRequest::decode("file/content", Some(params)).unwrap();
    assert_eq!(
        host.dispatch(&actor, content).await.unwrap().body["dataBase64"],
        "iVBORw0KGgo="
    );

    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn stdio_reports_the_attached_runtime_managed_worker_capability() {
    use serde_json::json;
    use talos_app_protocol::requests::ClientRequest;
    use talos_app_server::AppServerApplication;

    let fixture = DesktopFixture::new().await;
    let mut host = fixture.host("Desktop");
    host.config.cloud.agent_base_url = "file:///unavailable-control-plane".into();
    let actor = Actor::regular("owner")
        .with_user_type(UserType::Max)
        .with_access_token("owner");
    let status = ClientRequest::decode("computer/readManagedWorker", None).unwrap();
    assert_eq!(
        host.dispatch(&actor, status).await.unwrap().body,
        json!({"enabled": false, "instance": null})
    );
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn desktop_agent_management_uses_server_dispatch_without_local_alias_rebinding() {
    use axum::{http::HeaderMap, routing::post, Json, Router};
    use serde_json::json;
    use talos_app_protocol::requests::ClientRequest;
    use talos_app_server::AppServerApplication;

    let router = Router::new().route(
        "/v1/app/request",
        post(
            |headers: HeaderMap, Json(params): Json<serde_json::Value>| async move {
                assert_eq!(headers["authorization"], "Bearer owner");
                assert!(!headers.contains_key("x-talos-computer"));
                Json(talos_types::ApiResponse::success(params))
            },
        ),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}", listener.local_addr().unwrap());
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let fixture = DesktopFixture::new().await;
    let mut host = fixture.host("Desktop");
    host.config.cloud.agent_base_url = endpoint;
    let actor = Actor::regular("owner").with_access_token("owner");
    let agent_ref = json!({"nodeId":"personal-computer", "agentId":"reviewer"});
    for (method, params) in [
        ("agent/list", json!({"nodeId":"personal-computer"})),
        ("agent/read", json!({"agentRef":agent_ref})),
        (
            "agent/create",
            json!({"agentRef":agent_ref,"name":"Reviewer","enabled":true,"description":"","providerKind":"kernel","avatar":{"type":"preset","shape":"orbit","color":"blue"}}),
        ),
        (
            "agent/update",
            json!({"agentRef":agent_ref,"expectedDefinitionRevision":1,"name":"Renamed","enabled":true,"description":"","avatar":{"type":"preset","shape":"orbit","color":"blue"}}),
        ),
        (
            "agent/delete",
            json!({"agentRef":agent_ref,"expectedDefinitionRevision":2}),
        ),
    ] {
        let mut request = ClientRequest::decode(method, Some(params)).unwrap();
        // A selected execution product does not own Agent metadata or identity.
        request.computer_id = Some("embedded".into());
        let expected = serde_json::to_value(&request.params).unwrap();
        assert_eq!(host.dispatch(&actor, request).await.unwrap().body, expected);
    }
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
    server.abort();
}
