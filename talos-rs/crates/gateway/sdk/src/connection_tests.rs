use super::*;
use crate::GatewayClient;

#[test]
fn discovery_requires_a_live_unambiguous_host_in_this_profile() {
    let temp = tempfile::tempdir().unwrap();
    let home = temp.path();
    assert!(discover(home, None).is_err());
    assert!(!directory(home).exists());
    let first = LocalGatewayRegistration::publish(home, 9011, "one".into(), false).unwrap();
    assert_eq!(discover(home, None).unwrap().port, 9011);
    let orphan = directory(home).join("orphan.json");
    std::fs::copy(&first.path, &orphan).unwrap();
    let lock = first.path.with_extension("lock");
    let mut permissions = lock.metadata().unwrap().permissions();
    permissions.set_readonly(true);
    std::fs::set_permissions(&lock, permissions).unwrap();
    assert_eq!(discover(home, None).unwrap().port, 9011);
    assert!(!orphan.with_extension("lock").exists());
    let second = LocalGatewayRegistration::publish(home, 9012, "two".into(), true).unwrap();
    assert!(discover(home, None).is_err());
    let selected = "https://127.0.0.1:9012";
    assert!(discover(home, Some(selected)).unwrap().server);
    for invalid in [
        "",
        "https://example.org:9011",
        "https://127.0.0.1:9012/path",
        "http://127.0.0.1:9011",
        "https://user@127.0.0.1:9011",
    ] {
        assert!(discover(home, Some(invalid)).is_err());
    }
    drop(second);
    assert!(discover(home, Some(selected)).is_err());
    // Simulate an unclean exit without retaining an OS lease.
    let stale = directory(home).join("stale.json");
    std::fs::copy(&first.path, &stale).unwrap();
    std::fs::write(stale.with_extension("lock"), "").unwrap();
    drop(first);
    assert!(discover(home, None).is_err());
}

#[tokio::test]
async fn explicit_gateway_scopes_only_requests_with_an_explicit_remote_target() {
    use axum::{routing::post, Json, Router};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let origin = format!("http://{}", listener.local_addr().unwrap());
    let router = Router::new().route(
        "/v1/app/request",
        post(
            |headers: axum::http::HeaderMap, Json(body): Json<serde_json::Value>| async move {
                assert_eq!(headers["authorization"], "Bearer fixture");
                if body["method"] == "builtinJob/list" {
                    assert_eq!(headers["x-talos-computer"], "remote-a");
                    assert_eq!(body["params"]["computerId"], "remote-a");
                    return Json(serde_json::json!({"status":"success","data":{"data":[]}}));
                }
                assert!(!headers.contains_key("x-talos-computer"));
                assert_eq!(
                    body,
                    serde_json::json!({"method":"session/count","params":{}})
                );
                Json(serde_json::json!({"status":"success","data":{"count":7}}))
            },
        ),
    );
    let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
    let config = GatewayClientConfig::explicit(&origin, String::from("fixture").into()).unwrap();
    let mut client = connect_gateway(config).await.unwrap();
    assert_eq!(
        client
            .count_sessions(Default::default())
            .await
            .unwrap()
            .count,
        7
    );
    client
        .list_builtin_jobs(talos_types::BuiltinJobListRequest {
            computer_id: "remote-a".into(),
        })
        .await
        .unwrap();
    // The previous selection must not stick to the client.
    client.count_sessions(Default::default()).await.unwrap();
    client.shutdown().await.unwrap();
    assert!(!server.is_finished());
    server.abort();
}

#[tokio::test]
async fn credentials_cannot_cross_configuration_modes() {
    let token = GatewayToken::from("hidden".to_owned());
    assert_eq!(format!("{token:?}"), "[REDACTED]");
    assert!(connect_gateway(GatewayClientConfig {
        gateway: None,
        token: Some(token)
    })
    .await
    .is_err());
    assert!(connect_gateway(GatewayClientConfig {
        gateway: Some("https://example.org".parse().unwrap()),
        token: None
    })
    .await
    .is_err());
    for uri in [
        "http://example.org",
        "https://user@host",
        "https://host/path",
        "https://host/path/..",
        "https://host:0",
        "https://@host",
        "https://host?query",
        "https://host#fragment",
    ] {
        assert!(GatewayClientConfig::explicit(uri, "token".to_owned().into()).is_err());
    }
}
