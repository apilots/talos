use super::*;
use talos_storage::SqliteStorage;

#[tokio::test]
async fn host_identity_survives_storage_reopen_without_a_second_identity() {
    let home = tempfile::tempdir().unwrap();
    let path = home.path().join("product.sqlite");
    let storage = SqliteStorage::new(path.to_str().unwrap()).await.unwrap();
    storage.execute("CREATE TABLE management_host_identity(singleton INTEGER PRIMARY KEY,host_id TEXT NOT NULL)", &[]).await.unwrap();
    let expected = open(&storage).await.unwrap();
    drop(storage);
    let reopened = SqliteStorage::new(path.to_str().unwrap()).await.unwrap();
    assert_eq!(open(&reopened).await.unwrap(), expected);
    assert_eq!(
        reopened
            .query("SELECT host_id FROM management_host_identity", &[])
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn capability_discovery_reports_assembled_modules_without_starting_them() {
    use tower::ServiceExt;
    for (owner, relay) in [
        (
            talos_types::NodeType::Personal,
            cfg!(feature = "relay-client"),
        ),
        (
            talos_types::NodeType::Managed,
            cfg!(feature = "relay-client"),
        ),
    ] {
        let response = crate::product_capability_routes(owner)
            .oneshot(
                axum::http::Request::builder()
                    .uri("/v1/capabilities")
                    .body(axum::body::Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        let bytes = axum::body::to_bytes(response.into_body(), 4096)
            .await
            .unwrap();
        let response: talos_types::ApiResponse<talos_app_protocol::requests::ServerCapabilities> =
            serde_json::from_slice(&bytes).unwrap();
        assert!(
            matches!(response, talos_types::ApiResponse::Success { data }
            if data.relay == relay)
        );
    }
}
