use super::*;

#[tokio::test]
async fn desktop_browser_requests_cross_jsonl_and_correlate_only_the_original_response() {
    use talos_browser::BrowserBackend;
    let host = crate::DesktopHostBridge::new();
    let backend = talos_browser::NativeBrowser::new(host.clone());
    let mut connection = TestConnection::new(
        128 * 1024,
        Arc::new(MockApp::default()),
        Arc::new(RejectingValidator),
        AppServerConfig {
            desktop_host: Some(host),
            ..Default::default()
        },
    );
    connection.send(&desktop_host_initialize_request()).await;
    let initialized = connection.response().await;
    assert!(initialized.get("result").is_some());
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        while !matches!(
            backend.readiness(talos_types::BrowserTargetKind::Managed),
            talos_types::BrowserReadiness::Ready
        ) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("trusted Desktop initialized");
    let request = tokio::spawn(async move { backend.open_local("alice".into()).await });
    let outgoing = connection.response().await;
    assert_eq!(outgoing["method"], "client/browser/execute");
    assert_eq!(outgoing["params"]["userId"], "alice");
    assert_eq!(outgoing["params"]["operation"]["kind"], "show");
    let wrong = json!({"jsonrpc":"2.0","id":"wrong-response","result":{"kind":"done"}});
    connection.send(&format!("{wrong}\n")).await;
    tokio::task::yield_now().await;
    assert!(!request.is_finished());
    let response = json!({"jsonrpc":"2.0","id":outgoing["id"],"result":{"kind":"done"}});
    connection.send(&format!("{response}\n")).await;
    request
        .await
        .expect("request task")
        .expect("correlated response");
    connection.finish().await;
}

#[tokio::test]
async fn business_request_does_not_block_its_own_host_request_or_response() {
    let host = crate::DesktopHostBridge::new();
    let app = Arc::new(MockApp {
        desktop_host: Some(talos_browser::NativeBrowser::new(host.clone())),
        ..Default::default()
    });
    let mut connection = TestConnection::new(
        128 * 1024,
        app,
        Arc::new(RejectingValidator),
        AppServerConfig {
            desktop_host: Some(host),
            ..Default::default()
        },
    );
    connection.send(&desktop_host_initialize_request()).await;
    connection.response().await;
    let browser = json!({"jsonrpc":"2.0","id":2,"method":"browser/operate","params":{"nodeId":"embedded","operation":{"kind":"read"}}});
    connection.send(&format!("{browser}\n")).await;
    let outgoing = tokio::time::timeout(std::time::Duration::from_secs(2), connection.response())
        .await
        .expect("host request while business dispatch waits");
    assert_eq!(outgoing["method"], "client/browser/execute");
    for id in 3..7 {
        let queued = json!({"jsonrpc":"2.0","id":id,"method":"session/read","params":{"sessionId":"queued"}});
        connection.send(&format!("{queued}\n")).await;
    }
    let response = json!({"jsonrpc":"2.0","id":outgoing["id"],"result":{"kind":"done"}});
    connection.send(&format!("{response}\n")).await;
    let result = tokio::time::timeout(std::time::Duration::from_secs(2), connection.response())
        .await
        .expect("business response");
    assert_eq!(result["id"], 2);
    assert!(result.get("result").is_some());
    for id in 3..7 {
        assert_eq!(connection.response().await["id"], id);
    }
    connection.finish().await;
}

fn desktop_host_initialize_request() -> String {
    let mut request: serde_json::Value =
        serde_json::from_str(&initialize_request("secret")).expect("initialize");
    request["params"]["client_info"]["kind"] = json!("desktop");
    format!("{request}\n{}", initialized_notification())
}
