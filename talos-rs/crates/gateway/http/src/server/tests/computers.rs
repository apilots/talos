use super::*;
use std::collections::BTreeMap;
use tokio::sync::Mutex;

async fn call(
    app: &Router,
    method: &str,
    path: &str,
    token: Option<&str>,
    body: Value,
) -> (StatusCode, axum::http::HeaderMap, Value) {
    let mut request = Request::builder()
        .method(method)
        .uri(path)
        .header("content-type", "application/json");
    if let Some(token) = token {
        request = request.header("authorization", format!("Bearer {token}"));
    }
    let response = app
        .clone()
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .unwrap();
    (status, headers, serde_json::from_slice(&bytes).unwrap())
}

#[derive(Default)]
struct MemoryComputerManagement {
    nodes: Mutex<BTreeMap<String, talos_types::NodeInfo>>,
}

impl talos_service::ComputerManagement for MemoryComputerManagement {
    fn list<'a>(
        &'a self,
        actor: &'a talos_service::Actor,
        request: talos_types::ComputerListRequest,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<talos_types::ComputerListResponse>> {
        Box::pin(async move {
            let query = request.query.unwrap_or_default().to_lowercase();
            let nodes = self.nodes.lock().await;
            let mut matching: Vec<_> = nodes
                .values()
                .filter(|node| node.owner_user_id.as_deref() == Some(actor.user_id.as_str()))
                .filter(|node| {
                    query.is_empty() || node.display_name.to_lowercase().contains(&query)
                })
                .cloned()
                .collect();
            let total = matching.len() as u64;
            let limit = request.limit.unwrap_or(50).clamp(1, 200) as usize;
            matching.truncate(limit);
            Ok(talos_types::ComputerListResponse {
                data: matching,
                next_cursor: None,
                total,
            })
        })
    }

    fn read<'a>(
        &'a self,
        actor: &'a talos_service::Actor,
        request: talos_types::GetNodeRequest,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<talos_types::NodeInfo>> {
        Box::pin(async move {
            let nodes = self.nodes.lock().await;
            let node = nodes.get(&request.node_id).ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                )
            })?;
            if node.owner_user_id.as_deref() != Some(actor.user_id.as_str()) {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                ));
            }
            Ok(node.clone())
        })
    }

    fn delete<'a>(
        &'a self,
        actor: &'a talos_service::Actor,
        request: talos_types::DeleteComputerRequest,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<talos_types::DeleteComputerResponse>> {
        Box::pin(async move {
            let mut nodes = self.nodes.lock().await;
            let Some(existing) = nodes.get(&request.node_id) else {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                ));
            };
            if existing.owner_user_id.as_deref() != Some(actor.user_id.as_str()) {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                ));
            }
            nodes.remove(&request.node_id);
            Ok(talos_types::DeleteComputerResponse {
                node_id: request.node_id,
            })
        })
    }

    fn create<'a>(
        &'a self,
        actor: &'a talos_service::Actor,
        request: talos_types::CreateNodeRequest,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<talos_types::CreatedNode>> {
        Box::pin(async move {
            let node_id = uuid::Uuid::new_v4().to_string();
            let token = format!("secret-{}", uuid::Uuid::new_v4());
            let now = chrono::Utc::now().timestamp();
            let info = talos_types::NodeInfo {
                node_id: node_id.clone(),
                display_name: request.display_name,
                mode: talos_types::NodeMode::Remote,
                endpoint: request.endpoint,
                status: talos_types::NodeStatus::Enabled,
                health: talos_types::NodeHealth::Unknown,
                lease_expires_at: None,
                last_heartbeat_at: None,
                created_at: now,
                updated_at: now,
                owner_user_id: Some(actor.user_id.clone()),
                available: false,
                credential_expires_at: Some(request.credential_expires_at),
                system_info: None,
            };
            self.nodes
                .lock()
                .await
                .insert(node_id.clone(), info.clone());
            Ok(talos_types::CreatedNode {
                node: info,
                credential: talos_types::NodeCredential {
                    node_id,
                    token,
                    expires_at: request.credential_expires_at,
                },
            })
        })
    }

    fn update<'a>(
        &'a self,
        actor: &'a talos_service::Actor,
        request: talos_types::UpdateNodeRequest,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<talos_types::NodeInfo>> {
        Box::pin(async move {
            let mut nodes = self.nodes.lock().await;
            let node = nodes.get_mut(&request.node_id).ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                )
            })?;
            if node.owner_user_id.as_deref() != Some(actor.user_id.as_str()) {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                ));
            }
            node.display_name = request.display_name;
            node.endpoint = request.endpoint;
            node.status = request.status;
            Ok(node.clone())
        })
    }

    fn rename<'a>(
        &'a self,
        actor: &'a talos_service::Actor,
        request: talos_types::RenameComputerRequest,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<talos_types::NodeInfo>> {
        Box::pin(async move {
            let mut nodes = self.nodes.lock().await;
            let node = nodes.get_mut(&request.node_id).ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                )
            })?;
            if node.owner_user_id.as_deref() != Some(actor.user_id.as_str()) {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                ));
            }
            node.display_name = request.display_name;
            Ok(node.clone())
        })
    }

    fn set_status<'a>(
        &'a self,
        actor: &'a talos_service::Actor,
        request: talos_types::SetComputerStatusRequest,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<talos_types::NodeInfo>> {
        Box::pin(async move {
            let mut nodes = self.nodes.lock().await;
            let node = nodes.get_mut(&request.node_id).ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                )
            })?;
            if node.owner_user_id.as_deref() != Some(actor.user_id.as_str()) {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                ));
            }
            node.status = request.status;
            Ok(node.clone())
        })
    }

    fn rotate_credential<'a>(
        &'a self,
        actor: &'a talos_service::Actor,
        request: talos_types::RotateCredentialRequest,
    ) -> agent_protocol::AgentFuture<'a, TalosResult<talos_types::NodeCredential>> {
        Box::pin(async move {
            let mut nodes = self.nodes.lock().await;
            let node = nodes.get_mut(&request.node_id).ok_or_else(|| {
                TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                )
            })?;
            if node.owner_user_id.as_deref() != Some(actor.user_id.as_str()) {
                return Err(TalosError::new(
                    talos_error::ErrorCode::ResourceNotFound,
                    "Computer not found",
                ));
            }
            node.credential_expires_at = Some(request.expires_at);
            let token = format!("rotated-{}", uuid::Uuid::new_v4());
            Ok(talos_types::NodeCredential {
                node_id: request.node_id,
                token,
                expires_at: request.expires_at,
            })
        })
    }
}

#[tokio::test]
async fn computer_http_management_preserves_identity_and_redacts_directory_secrets() {
    let embedded = talos_types::NodeInfo {
        node_id: "embedded".into(),
        display_name: "Embedded Agent".into(),
        mode: talos_types::NodeMode::Embedded,
        endpoint: None,
        status: talos_types::NodeStatus::Enabled,
        health: talos_types::NodeHealth::Healthy,
        lease_expires_at: None,
        last_heartbeat_at: None,
        created_at: 0,
        updated_at: 0,
        owner_user_id: None,
        available: true,
        credential_expires_at: None,
        system_info: None,
    };
    let nodes = talos_service::ProductNodeAccess::computer(embedded, Default::default());
    nodes.set_remote_management(Arc::new(MemoryComputerManagement::default()));
    let state = build_test_state(TestStateConfig {
        nodes: Some(nodes),
        ..Default::default()
    })
    .await;
    // Exercise the actual Computer routes and authentication middleware.
    let app = auth_router(state);
    let (status, _, _) = call(
        &app,
        "GET",
        "/v1/computers",
        /* token */ None,
        serde_json::json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, headers, created) = call(
        &app,
        "POST",
        "/v1/computers",
        Some("owner"),
        serde_json::json!({
            "displayName": "Laptop", "credentialExpiresAt": chrono::Utc::now().timestamp() + 3600
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["cache-control"], "no-store");
    let node_id = created["data"]["node"]["nodeId"].as_str().unwrap();
    let credential = created["data"]["credential"]["token"].as_str().unwrap();
    assert!(!node_id.is_empty());
    assert!(!credential.is_empty());
    let path = format!("/v1/computers/{node_id}");
    let (status, _, _) = call(&app, "GET", &path, Some("other"), serde_json::json!(null)).await;
    assert_eq!(status, StatusCode::NOT_FOUND);
    let (status, _, page) = call(
        &app,
        "GET",
        "/v1/computers?query=laptop&limit=1",
        Some("owner"),
        serde_json::json!(null),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(page["data"]["total"], 1);
    assert_eq!(page["data"]["data"][0]["nodeId"], node_id);
    assert!(!page.to_string().contains(credential));
    assert_eq!(page["data"]["data"][0]["available"], false);
    let (status, _, renamed) = call(
        &app,
        "PATCH",
        &format!("{path}/name"),
        Some("owner"),
        serde_json::json!({
            "nodeId": node_id, "displayName": "Renamed laptop"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(renamed["data"]["nodeId"], node_id);
    let (status, _, disabled) = call(
        &app,
        "PUT",
        &format!("{path}/status"),
        Some("owner"),
        serde_json::json!({
            "nodeId": node_id, "status": "disabled"
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(disabled["data"]["displayName"], "Renamed laptop");
    assert_eq!(disabled["data"]["status"], "disabled");
    let (status, headers, rotated) = call(
        &app,
        "POST",
        &format!("{path}/credential"),
        Some("owner"),
        serde_json::json!({
            "nodeId": node_id, "expiresAt": chrono::Utc::now().timestamp() + 7200
        }),
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers["cache-control"], "no-store");
    assert_eq!(rotated["data"]["nodeId"], node_id);
    assert_ne!(rotated["data"]["token"], credential);
    let (status, _, read) = call(&app, "GET", &path, Some("owner"), serde_json::json!(null)).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(read["data"]["nodeId"], node_id);
    assert!(!read.to_string().contains(credential));
    assert!(!read
        .to_string()
        .contains(rotated["data"]["token"].as_str().unwrap()));
    let (status, _, deleted) = call(&app, "DELETE", &path, Some("owner"), Value::Null).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(deleted["data"]["nodeId"], node_id);
}

#[tokio::test]
async fn single_node_local_access_reads_embedded_and_rejects_remote_provisioning() {
    let state = test_state(false).await;
    let app = auth_router(state);
    let (status, _, _) = call(&app, "POST", "/v1/computers/enrollment", None, Value::Null).await;
    assert_eq!(status, StatusCode::UNAUTHORIZED);
    let (status, _, _) = call(
        &app,
        "POST",
        "/v1/computers/enrollment",
        Some("owner"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, _) = call(
        &app,
        "POST",
        "/v1/computers",
        Some("owner"),
        serde_json::json!({
            "displayName": "Remote", "credentialExpiresAt": chrono::Utc::now().timestamp() + 3600
        }),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE);
    let (status, _, embedded) = call(
        &app,
        "GET",
        "/v1/computers/embedded",
        Some("owner"),
        Value::Null,
    )
    .await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(embedded["data"]["nodeId"], "embedded");
}
