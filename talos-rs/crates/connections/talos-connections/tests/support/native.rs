//! Local introspection and real SDK device proofs shared by Connections and Host tests.
use serde_json::{json, Value};
use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
};
use talos_auth::{AuthService, CloudAuthService, CloudSessionCache};
use talos_sdk::computer_routes::{
    proof::sha256_base64url, EnrolledDevice, RemotePlatformAdapter, RequestProofInput,
};
use talos_types::{
    ResolveComputerRouteRequest, RouteKind, RouteOperation, COMPUTER_REQUEST_TARGET,
};
use tokio::net::TcpListener;
use tokio_util::sync::CancellationToken;
pub(crate) struct TestCloudAuth {
    auth: Arc<CloudAuthService>,
    shutdown: CancellationToken,
}

impl Drop for TestCloudAuth {
    fn drop(&mut self) {
        self.shutdown.cancel();
    }
}

impl TestCloudAuth {
    pub(crate) async fn start() -> Self {
        use axum::{routing::post, Json, Router};

        let app = Router::new()
            .route(
                "/v1/auth/introspect",
                post(|Json(body): Json<Value>| async move {
                    let token = body
                        .get("token")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let (user_id, role) = match token {
                        "alice-token" => ("alice", "user"),
                        "bob-token" => ("bob", "user"),
                        "server-token" => ("anonymous", "user"),
                        "foreign-token" => ("other-account", "user"),
                        "user-1" => ("user-1", "user"),
                        "user-2" => ("user-2", "user"),
                        "admin" | "admin-token" => ("admin", "admin"),
                        _ => return Json(json!({ "active": false })),
                    };
                    Json(json!({
                        "active": true,
                        "user": {
                            "user_id": user_id,
                            "username": user_id,
                            "email": format!("{user_id}@example.test"),
                            "role": role,
                            "type": "free",
                            "status": "active",
                            "email_verified": true,
                            "set_password_required": false,
                            "disabled": false,
                            "created_at_ms": 100,
                            "updated_at_ms": 200
                        },
                        "capabilities": {
                            "is_admin": role == "admin",
                            "role": role,
                            "scopes": []
                        },
                        "entitlement": {
                            "can_use": true,
                            "plan": "free",
                            "reason": null
                        },
                        "expires_at_ms": CloudSessionCache::now_ms() + 3_600_000
                    }))
                }),
            )
            .route(
                "/v1/auth/logout",
                post(|| async { Json(json!({ "success": true })) }),
            );

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let shutdown = CancellationToken::new();
        let stop = shutdown.clone();
        tokio::spawn(async move {
            axum::serve(listener, app)
                .with_graceful_shutdown(stop.cancelled_owned())
                .await
                .unwrap();
        });
        let auth = Arc::new(CloudAuthService::new(format!("http://{addr}")));
        Self { auth, shutdown }
    }

    pub(crate) fn service(&self) -> Arc<dyn AuthService> {
        self.auth.clone()
    }
}

fn enrolled_device_for(token: &str, computer_id: &str) -> EnrolledDevice {
    let pkcs8 = {
        static KEYS: std::sync::LazyLock<Mutex<HashMap<String, Vec<u8>>>> =
            std::sync::LazyLock::new(Default::default);
        let mut keys = KEYS.lock().expect("device keys lock");
        keys.entry(token.to_owned())
            .or_insert_with(|| {
                ring::signature::Ed25519KeyPair::generate_pkcs8(&ring::rand::SystemRandom::new())
                    .unwrap()
                    .as_ref()
                    .to_vec()
            })
            .clone()
    };
    EnrolledDevice::automatic(&pkcs8, computer_id.to_owned()).unwrap()
}

pub(crate) async fn sign_native_binding(
    token: &str,
    computer_id: &str,
    binding: &str,
) -> (String, String) {
    let device = enrolled_device_for(token, computer_id);
    let device_key_id = device.device_key_id();
    let proof = device
        .sign_request_proof(&RequestProofInput {
            method: "POST".into(),
            origin: "http://127.0.0.1".into(),
            request_path: binding.to_owned(),
            url: "http://127.0.0.1".into(),
            route_session_id: String::new(),
            device_key_id: device_key_id.clone(),
            computer_id: computer_id.to_owned(),
            route_id: String::new(),
            route_kind: RouteKind::Native,
            operation: RouteOperation::ComputerRequest,
            target_session_id: COMPUTER_REQUEST_TARGET.into(),
        })
        .await
        .unwrap();
    (device_key_id, proof)
}

pub(crate) async fn enrollment(
    token: &str,
    computer_id: &str,
) -> (ResolveComputerRouteRequest, String) {
    let fp = sha256_base64url(token.as_bytes());
    let binding = format!("talos.device-access.v1.{fp}");
    let (device_key_id, proof) = sign_native_binding(token, computer_id, &binding).await;
    let body = ResolveComputerRouteRequest {
        target_session_id: COMPUTER_REQUEST_TARGET.into(),
        operations: vec![RouteOperation::ComputerRequest],
        lan_direct_version: None,
        device_key_id: device_key_id.clone(),
    };
    (body, proof)
}
