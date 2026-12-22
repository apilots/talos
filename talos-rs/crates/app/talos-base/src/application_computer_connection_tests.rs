//! Real HTTP/Connections regressions for independent dials and lifecycle-bound publication.
use super::*;
use axum::{
    extract::{Path as AxumPath, Query, State},
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, patch},
    Json,
};
use std::sync::Arc;
use talos_service::coordinator::AgentCoordinator;
use talos_store::node::AgentNodeStore;

fn actor() -> talos_service::Actor {
    talos_service::Actor::regular("account").with_access_token("credential")
}

#[derive(Clone)]
struct Gateway {
    entered: tokio::sync::mpsc::UnboundedSender<String>,
    release: Arc<tokio::sync::Semaphore>,
    directory: Arc<std::sync::RwLock<Vec<talos_types::NodeInfo>>>,
    block_directory: Arc<std::sync::atomic::AtomicBool>,
    block_read: Arc<std::sync::atomic::AtomicBool>,
    block_response: Arc<std::sync::atomic::AtomicBool>,
    block_mutation: Arc<std::sync::atomic::AtomicBool>,
    fail_directory: Arc<std::sync::atomic::AtomicBool>,
    get_node_failure: Arc<std::sync::RwLock<Option<talos_error::TalosError>>>,
    created_response: Arc<std::sync::RwLock<Option<talos_types::NodeInfo>>>,
}

fn error_response<T: serde::Serialize>(error: &talos_error::TalosError) -> Response {
    let status = match error.error_code() {
        ErrorCode::InvalidRequest => StatusCode::BAD_REQUEST,
        ErrorCode::Unauthenticated => StatusCode::UNAUTHORIZED,
        ErrorCode::PermissionDenied => StatusCode::FORBIDDEN,
        ErrorCode::ResourceNotFound => StatusCode::NOT_FOUND,
        ErrorCode::ResourceExpired => StatusCode::GONE,
        ErrorCode::Conflict => StatusCode::CONFLICT,
        ErrorCode::Timeout => StatusCode::GATEWAY_TIMEOUT,
        ErrorCode::ServiceUnavailable => StatusCode::SERVICE_UNAVAILABLE,
        _ => StatusCode::INTERNAL_SERVER_ERROR,
    };
    (
        status,
        Json(talos_types::ApiResponse::<T>::error(error.to_api_error())),
    )
        .into_response()
}

async fn list_computers_handler(
    State(gateway): State<Gateway>,
    Query(request): Query<talos_types::ComputerListRequest>,
) -> Response {
    if gateway
        .fail_directory
        .load(std::sync::atomic::Ordering::SeqCst)
    {
        return error_response::<talos_types::ComputerListResponse>(&talos_error::TalosError::new(
            ErrorCode::ServiceUnavailable,
            "controlled directory outage",
        ));
    }
    let mut nodes = gateway.directory.read().unwrap().clone();
    nodes.sort_by(|a, b| a.node_id.cmp(&b.node_id));
    if gateway
        .block_directory
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        gateway.entered.send("directory".into()).unwrap();
        gateway.release.acquire().await.unwrap().forget();
    }
    let nodes: Vec<_> = nodes
        .into_iter()
        .filter(|node| {
            request
                .cursor
                .as_ref()
                .is_none_or(|cursor| node.node_id > *cursor)
        })
        .collect();
    let total = nodes.len() as u64;
    let end = 2.min(nodes.len());
    let next_cursor = (end < nodes.len()).then(|| nodes[end - 1].node_id.clone());
    Json(talos_types::ApiResponse::success(
        talos_types::ComputerListResponse {
            data: nodes[..end].to_vec(),
            next_cursor,
            total,
        },
    ))
    .into_response()
}

async fn create_computer_handler(
    State(gateway): State<Gateway>,
    Json(request): Json<talos_types::CreateNodeRequest>,
) -> Response {
    if gateway
        .block_mutation
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        gateway.entered.send("before-commit".into()).unwrap();
        gateway.release.acquire().await.unwrap().forget();
    }
    let mut node = directory_node("created");
    node.display_name = request.display_name;
    node.endpoint = request.endpoint;
    node.owner_user_id = Some(request.owner_user_id.unwrap_or_else(|| "account".into()));
    gateway.directory.write().unwrap().push(node.clone());
    if gateway
        .block_response
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        gateway.entered.send("create".into()).unwrap();
        gateway.release.acquire().await.unwrap().forget();
    }
    let node = gateway
        .created_response
        .read()
        .unwrap()
        .clone()
        .unwrap_or(node);
    Json(talos_types::ApiResponse::success(
        talos_types::CreatedNode {
            node,
            credential: talos_types::NodeCredential {
                node_id: "created".into(),
                token: "fixture-credential".into(),
                expires_at: request.credential_expires_at,
            },
        },
    ))
    .into_response()
}

async fn get_computer_handler(
    State(gateway): State<Gateway>,
    AxumPath(node_id): AxumPath<String>,
) -> Response {
    if let Some(error) = gateway.get_node_failure.read().unwrap().as_ref() {
        return error_response::<talos_types::NodeInfo>(error);
    }
    let node = gateway
        .directory
        .read()
        .unwrap()
        .iter()
        .find(|node| node.node_id == node_id)
        .cloned();
    if node_id == "slow"
        && gateway
            .block_read
            .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        gateway.entered.send("slow".into()).unwrap();
        gateway.release.acquire().await.unwrap().forget();
    }
    if node.is_some() || ["fast", "slow", "resumed", "created"].contains(&node_id.as_str()) {
        return match node {
            Some(node) => Json(talos_types::ApiResponse::success(node)).into_response(),
            None => error_response::<talos_types::NodeInfo>(&talos_error::TalosError::localized(
                talos_error::ErrorLocalization::ComputerRegistrationRemoved,
            )),
        };
    }
    if node_id.starts_with("status-") {
        gateway.entered.send(format!("status:{node_id}")).unwrap();
        gateway.release.acquire().await.unwrap().forget();
    }
    let owner = if node_id == "foreign" {
        "other"
    } else {
        "account"
    };
    let now = chrono::Utc::now().timestamp();
    let node = talos_types::NodeInfo {
        display_name: node_id.clone(),
        node_id,
        mode: talos_types::NodeMode::Remote,
        endpoint: None,
        status: talos_types::NodeStatus::Enabled,
        health: talos_types::NodeHealth::Healthy,
        lease_expires_at: Some(now + 60),
        last_heartbeat_at: Some(now),
        created_at: now,
        updated_at: now,
        owner_user_id: Some(owner.into()),
        available: true,
        credential_expires_at: None,
        system_info: None,
    };
    Json(talos_types::ApiResponse::success(node)).into_response()
}

async fn delete_computer_handler(
    State(gateway): State<Gateway>,
    AxumPath(node_id): AxumPath<String>,
) -> Response {
    gateway
        .directory
        .write()
        .unwrap()
        .retain(|node| node.node_id != node_id);
    Json(talos_types::ApiResponse::success(
        talos_types::DeleteComputerResponse { node_id },
    ))
    .into_response()
}

async fn rename_computer_handler(
    State(gateway): State<Gateway>,
    AxumPath(node_id): AxumPath<String>,
    Json(request): Json<talos_types::RenameComputerRequest>,
) -> Response {
    if gateway
        .block_mutation
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        gateway.entered.send("before-commit".into()).unwrap();
        gateway.release.acquire().await.unwrap().forget();
    }
    let node = {
        let mut nodes = gateway.directory.write().unwrap();
        let Some(node) = nodes.iter_mut().find(|node| node.node_id == node_id) else {
            return error_response::<talos_types::NodeInfo>(&talos_error::TalosError::new(
                ErrorCode::ResourceNotFound,
                "Computer",
            ));
        };
        node.display_name = request.display_name;
        node.updated_at += 1;
        node.clone()
    };
    if gateway
        .block_response
        .swap(false, std::sync::atomic::Ordering::SeqCst)
    {
        gateway.entered.send("rename".into()).unwrap();
        gateway.release.acquire().await.unwrap().forget();
    }
    Json(talos_types::ApiResponse::success(node)).into_response()
}

struct FixtureRuntime(Option<crate::TalosApplicationRuntime>);
impl std::ops::Deref for FixtureRuntime {
    type Target = crate::TalosApplicationRuntime;
    fn deref(&self) -> &Self::Target {
        self.0.as_ref().expect("running fixture")
    }
}
struct Fixture {
    runtime: FixtureRuntime,
    identity: talos_auth::RequestIdentity,
    entered: tokio::sync::mpsc::UnboundedReceiver<String>,
    release: Arc<tokio::sync::Semaphore>,
    directory: Arc<std::sync::RwLock<Vec<talos_types::NodeInfo>>>,
    block_directory: Arc<std::sync::atomic::AtomicBool>,
    block_read: Arc<std::sync::atomic::AtomicBool>,
    block_response: Arc<std::sync::atomic::AtomicBool>,
    block_mutation: Arc<std::sync::atomic::AtomicBool>,
    fail_directory: Arc<std::sync::atomic::AtomicBool>,
    get_node_failure: Arc<std::sync::RwLock<Option<talos_error::TalosError>>>,
    created_response: Arc<std::sync::RwLock<Option<talos_types::NodeInfo>>>,
    gateway: tokio::task::JoinHandle<()>,
    auth: tokio::task::JoinHandle<()>,
    _home: tempfile::TempDir,
}

impl Fixture {
    async fn refresh_directory(
        &self,
        actor: &talos_service::Actor,
    ) -> talos_error::TalosResult<()> {
        self.runtime.host.refresh_computer_directory(actor).await
    }

    fn spawn_directory_refresh(
        &self,
        actor: talos_service::Actor,
    ) -> tokio::task::JoinHandle<talos_error::TalosResult<()>> {
        let host = self.runtime.host.clone();
        tokio::spawn(async move { host.refresh_computer_directory(&actor).await })
    }

    async fn list_computers(
        &self,
        actor: &talos_service::Actor,
        request: talos_types::ComputerListRequest,
    ) -> talos_error::TalosResult<talos_types::ComputerListResponse> {
        self.runtime.service.list_computers(actor, request).await
    }

    async fn read_computer(
        &self,
        actor: &talos_service::Actor,
        node_id: String,
    ) -> talos_error::TalosResult<talos_types::NodeInfo> {
        self.runtime
            .service
            .nodes
            .read_computer(actor, talos_types::GetNodeRequest { node_id })
            .await
    }

    async fn start() -> Self {
        Self::with_policy(Default::default()).await
    }

    async fn with_policy(policy: crate::ComputerRegistration) -> Self {
        use axum::{routing::post, Json, Router};
        use serde_json::json;
        let _ = rustls::crypto::aws_lc_rs::default_provider().install_default();
        let home = tempfile::tempdir().unwrap();
        let auth_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut config = snapshot_config(home.path());
        config.cloud.api_base_url = format!("http://{}", auth_listener.local_addr().unwrap());
        let auth = tokio::spawn(async move {
            axum::serve(auth_listener, Router::new().route("/v1/auth/introspect", post(|| async {
                Json(json!({"active":true,
                    "user":{"user_id":"account","email":"test@example.invalid","username":"test","role":"user","type":"free","status":"active"},
                    "capabilities":{"is_admin":false,"role":"user","scopes":[]},
                    "entitlement":{"can_use":true,"plan":"free","reason":null},"expires_at_ms":null}))
            }))).await.unwrap();
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        config.cloud.agent_base_url = format!("http://{}", listener.local_addr().unwrap());
        config.cloud.agent_trusted_ca_file = None;
        crate::tests::persist_fixture_config(&config);
        let (entered, observed) = tokio::sync::mpsc::unbounded_channel();
        let release = Arc::new(tokio::sync::Semaphore::new(0));
        let directory = Arc::new(std::sync::RwLock::new(
            ["slow", "resumed", "fast"]
                .into_iter()
                .map(directory_node)
                .collect(),
        ));
        let block_directory = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let block_read = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let fail_directory = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let block_response = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let block_mutation = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let get_node_failure = Arc::new(std::sync::RwLock::new(None));
        let created_response = Arc::new(std::sync::RwLock::new(None));
        let service = Gateway {
            entered,
            release: release.clone(),
            directory: directory.clone(),
            block_directory: block_directory.clone(),
            block_read: block_read.clone(),
            block_response: block_response.clone(),
            block_mutation: block_mutation.clone(),
            fail_directory: fail_directory.clone(),
            get_node_failure: get_node_failure.clone(),
            created_response: created_response.clone(),
        };
        let gateway_router = Router::new()
            .route(
                "/v1/computers",
                get(list_computers_handler).post(create_computer_handler),
            )
            .route(
                "/v1/computers/:node_id",
                get(get_computer_handler).delete(delete_computer_handler),
            )
            .route(
                "/v1/computers/:node_id/name",
                patch(rename_computer_handler),
            )
            .with_state(service);
        let gateway = tokio::spawn(async move {
            axum::serve(listener, gateway_router).await.unwrap();
        });
        let runtime = crate::application_runtime::build_application_runtime_with_policy(
            config,
            Some(&Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite")),
            Default::default(),
            crate::LocalProduct::AppServer,
            policy,
        )
        .await
        .unwrap();
        // Leave "fast" absent to exercise access before the directory refresh completes.
        let now = chrono::Utc::now().timestamp();
        for node_id in ["slow", "resumed"] {
            runtime
                .host
                .stores
                .nodes
                .confirm_remote_computer(&talos_types::NodeInfo {
                    node_id: node_id.into(),
                    display_name: node_id.into(),
                    mode: talos_types::NodeMode::Remote,
                    endpoint: None,
                    status: talos_types::NodeStatus::Enabled,
                    health: talos_types::NodeHealth::Healthy,
                    lease_expires_at: None,
                    last_heartbeat_at: None,
                    created_at: now,
                    updated_at: now,
                    owner_user_id: Some("account".into()),
                    available: true,
                    credential_expires_at: None,
                    system_info: None,
                })
                .await
                .unwrap();
        }
        let identity = runtime
            .host
            .auth_service
            .verify_access_token("credential")
            .await
            .unwrap();
        Self {
            runtime: FixtureRuntime(Some(runtime)),
            identity,
            entered: observed,
            release,
            directory,
            block_directory,
            block_read,
            block_response,
            block_mutation,
            fail_directory,
            get_node_failure,
            created_response,
            gateway,
            auth,
            _home: home,
        }
    }

    async fn shutdown_runtime(&self) {
        self.runtime.shutdown_host().await.unwrap();
        self.runtime
            .worker_rpc
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .unwrap();
        self.runtime.resource_stop.cancel();
        self.runtime.automation.shutdown().await.unwrap();
        self.runtime
            .worker
            .as_ref()
            .unwrap()
            .shutdown()
            .await
            .unwrap();
    }

    async fn restart(&mut self) {
        self.shutdown_runtime().await;
        let config = self.runtime.host.config.clone();
        drop(self.runtime.0.take());
        self.runtime = FixtureRuntime(Some(
            crate::build_application_runtime_with_migration_dir(
                config,
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
            )
            .await
            .unwrap(),
        ));
    }

    async fn finish(self) {
        self.shutdown_runtime().await;
        self.gateway.abort();
        self.auth.abort();
    }
}

#[tokio::test]
async fn connection_admission_uses_server_authority_and_rejects_foreign_computers() {
    let mut fixture = Fixture::start().await;
    let nodes = &fixture.runtime.host.stores.nodes;
    let error = fixture
        .runtime
        .connect_computer(&fixture.identity, "foreign")
        .await
        .unwrap_err();
    assert!(error.is_code(talos_error::ErrorCode::PermissionDenied));
    assert!(nodes.get("foreign").await.unwrap().is_none());
    assert!(fixture.entered.try_recv().is_err());

    nodes
        .reconcile_deleted_registration("deleted", "account")
        .await
        .unwrap();
    fixture
        .runtime
        .connect_computer(&fixture.identity, "deleted")
        .await
        .unwrap();
    assert!(
        nodes.get("deleted").await.unwrap().is_none(),
        "Remote selection must not persist a Worker registration locally"
    );
    assert!(fixture.entered.try_recv().is_err());
    assert!(fixture
        .runtime
        .coordinator
        .worker_environment("deleted", "account")
        .await
        .is_err());
    fixture.finish().await;
}

#[tokio::test]
async fn slow_directory_check_does_not_block_another_computer_or_logout() {
    let mut fixture = Fixture::start().await;
    let host = fixture.runtime.host.clone();
    let identity = fixture.identity.clone();
    let slow = tokio::spawn(async move { host.connect_computer(&identity, "status-slow").await });
    assert_eq!(fixture.entered.recv().await.unwrap(), "status:status-slow");
    tokio::time::timeout(
        Duration::from_secs(2),
        fixture.runtime.connect_computer(&fixture.identity, "fast"),
    )
    .await
    .expect("independent directory check must not wait")
    .unwrap();
    assert!(fixture
        .runtime
        .coordinator
        .worker_environment("fast", "account")
        .await
        .is_err());
    let actor = actor();
    tokio::time::timeout(
        Duration::from_secs(2),
        fixture.runtime.service.suspend_account_host(&actor),
    )
    .await
    .expect("logout must not wait for remote lookup")
    .unwrap();
    fixture.release.add_permits(1);
    assert!(slow
        .await
        .unwrap()
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Unauthenticated));
    assert!(fixture
        .runtime
        .coordinator
        .worker_environment("status-slow", "account")
        .await
        .is_err());
    fixture.finish().await;
}

#[tokio::test]
async fn shutdown_rejects_a_late_directory_check_without_local_publication() {
    let mut fixture = Fixture::start().await;
    let host = fixture.runtime.host.clone();
    let identity = fixture.identity.clone();
    let slow = tokio::spawn(async move { host.connect_computer(&identity, "status-slow").await });
    assert_eq!(fixture.entered.recv().await.unwrap(), "status:status-slow");
    tokio::time::timeout(Duration::from_secs(2), fixture.runtime.shutdown_host())
        .await
        .expect("shutdown must not wait for lookup")
        .unwrap();
    fixture.release.add_permits(1);
    assert!(slow
        .await
        .unwrap()
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Unauthenticated));
    assert!(fixture
        .runtime
        .coordinator
        .worker_environment("status-slow", "account")
        .await
        .is_err());
    fixture.finish().await;
}

#[path = "application_computer_directory_tests.rs"]
mod directory;

fn directory_node(id: &str) -> talos_types::NodeInfo {
    talos_types::NodeInfo {
        node_id: id.into(),
        display_name: format!("Server {id}"),
        owner_user_id: Some("account".into()),
        mode: talos_types::NodeMode::Remote,
        endpoint: None,
        status: talos_types::NodeStatus::Enabled,
        health: talos_types::NodeHealth::Healthy,
        available: true,
        lease_expires_at: Some(chrono::Utc::now().timestamp() + 60),
        last_heartbeat_at: Some(chrono::Utc::now().timestamp()),
        credential_expires_at: None,
        created_at: 3,
        updated_at: 4,
        system_info: None,
    }
}

#[path = "application_computer_confirmation_tests.rs"]
mod confirmation;

#[tokio::test]
async fn local_terminal_uses_embedded_worker_without_gateway_or_host_privileges() {
    let fixture = Fixture::with_policy(crate::ComputerRegistration::LocalOnly).await;
    let host = &fixture.runtime.host;
    *host.local_owner.write().unwrap() = Some("desktop-owner".into());
    let user = actor();
    fixture.runtime.service.resume_account_host(&user);
    assert_eq!(
        host.resolve_computer(&user, "embedded").await.unwrap(),
        "embedded"
    );
    assert!(!host.owns_local_computer(&user).await.unwrap());
    assert!(host
        .resolve_computer(&user, "fast")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(host.local_node(&user, "fast").await.is_err());
    assert!(host.background.lock().unwrap().tasks.is_empty());
    let mismatched = Actor::regular("desktop-owner").with_access_token("credential");
    assert!(host
        .resolve_computer(&mismatched, "embedded")
        .await
        .is_err());
    fixture.finish().await;
}
