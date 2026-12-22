use crate::agent_resource_authorization::tests::session_record;
use std::path::Path;
use std::sync::Arc;
use talos_auth::{
    AuthService, CloudSessionCache, CloudSessionCacheEntry, CloudSessionUserSnapshot,
    OpenModeUserService, RequestIdentity, UserRole, UserType,
};
use talos_config::{Config, TalosPaths, YamlConfigStore};
use talos_connections::{run_migrations, ConnectionsConfig, ConnectionsServer, ConnectionsStore};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_service::coordinator::AgentCoordinator;
use talos_service::{AccountService, Actor};
use talos_storage::SqliteStorage;
use tokio_util::sync::CancellationToken;

use super::DesktopApplication;

struct TestAuth;

#[async_trait::async_trait]
impl AuthService for TestAuth {
    async fn logout(&self, _: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        let (user_id, role) = match token {
            "user-1" => ("user-1", UserRole::User),
            "user-2" => ("user-2", UserRole::User),
            "admin" => ("admin", UserRole::Admin),
            _ => {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "User token is invalid",
                ))
            }
        };
        Ok(RequestIdentity {
            user_id: user_id.into(),
            username: None,
            role,
            user_type: Default::default(),
            auth_disabled: false,
            access_token: Some(token.into()),
        })
    }
}

struct DesktopFixture {
    home: tempfile::TempDir,
    config: Config,
    connections: ConnectionsServer,
    runtime: crate::TalosApplicationRuntime,
    stop: CancellationToken,
    server: tokio::task::JoinHandle<TalosResult<()>>,
}

impl DesktopFixture {
    async fn new() -> Self {
        Self::with_auth(Arc::new(TestAuth), None).await
    }

    async fn with_auth(gateway_auth: Arc<dyn AuthService>, cloud_api: Option<String>) -> Self {
        // The actual Worker directory picker is confined to the process HOME.
        // Keep all product state in an owned temporary child of that boundary.
        let home = tempfile::Builder::new()
            .prefix(".talos-desktop-test-")
            .tempdir_in(std::env::var_os("HOME").unwrap())
            .unwrap();
        let paths = TalosPaths::from_home(home.path().to_path_buf());
        paths.ensure_base_dirs().unwrap();
        let certificate = rcgen::generate_simple_self_signed(vec!["127.0.0.1".into()]).unwrap();
        let cert = paths.conf_dir.join("ca.crt");
        std::fs::write(&cert, certificate.cert.pem()).unwrap();

        let conn_db = paths.data_dir.join("connections.db");
        let conn_storage = SqliteStorage::new(conn_db.to_str().unwrap()).await.unwrap();
        run_migrations(conn_storage.pool()).await.unwrap();
        let connections = ConnectionsServer::new(
            ConnectionsStore::new(conn_storage.pool().clone()),
            gateway_auth,
            ConnectionsConfig::default(),
        );

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let address = listener.local_addr().unwrap();
        let stop = CancellationToken::new();
        let router = connections.router(stop.clone());
        let shutdown = stop.clone();
        let server = tokio::spawn(async move {
            axum::serve(listener, router)
                .with_graceful_shutdown(shutdown.cancelled_owned())
                .await
                .map_err(|error| TalosError::internal_with_source("Connections test server", error))
        });

        let mut config = Config::default().with_runtime_paths(paths);
        config.apply_derived_paths();
        if let Some(cloud_api) = cloud_api {
            config.cloud.api_base_url = cloud_api;
            config.gateway.auth = true;
        }
        config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
            name: config.llm.model.clone(),
            context_window: 32768,
            ..talos_config::ProviderModelConfig::new(config.llm.model.clone())
        }];
        config.cloud.agent_base_url = format!("http://{address}");
        config.cloud.agent_trusted_ca_file = Some(cert);
        persist_desktop_config(&config);
        let mut runtime = crate::build_application_runtime_with_migration_dir(
            config.clone(),
            &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
        )
        .await
        .unwrap();
        runtime.auth_service = Arc::new(TestAuth);
        runtime
            .service
            .account
            .set_cloud_session_cache(CloudSessionCache::for_talos_home(home.path()))
            .unwrap();
        Self {
            runtime,
            home,
            config,
            connections,
            stop,
            server,
        }
    }

    fn login(&self, user_id: &str) {
        let now = CloudSessionCache::now_ms();
        CloudSessionCache::for_talos_home(self.home.path())
            .store(&CloudSessionCacheEntry {
                schema_version: 2,
                cloud_api_base_url: self.config.cloud.api_base_url.clone(),
                access_token: user_id.into(),
                token_type: "Bearer".into(),
                expires_at_ms: Some(now + 60_000),
                last_used_at_ms: now,
                user: CloudSessionUserSnapshot {
                    user_id: user_id.into(),
                    username: user_id.into(),
                    email: None,
                    role: UserRole::User,
                    r#type: UserType::Free,
                },
            })
            .unwrap();
    }

    fn host(&self, device_name: &str) -> DesktopApplication {
        let account = AccountService::new(
            Arc::new(TestAuth),
            Arc::new(OpenModeUserService),
            self.config.cloud.api_base_url.clone(),
        );
        account
            .set_cloud_session_cache(CloudSessionCache::for_talos_home(self.home.path()))
            .unwrap();
        let app = Arc::new(talos_app_server::TalosApplicationAdapter::new(
            self.runtime.service.clone(),
            128,
        ));
        let mut host = DesktopApplication::new(
            &self.runtime,
            device_name.into(),
            app,
            talos_app_server::DesktopHostBridge::new(),
        );
        host.account = account;
        host
    }

    async fn registered(&self, node_id: &str) -> talos_types::NodeInfo {
        tokio::time::timeout(std::time::Duration::from_secs(20), async {
            loop {
                let info = self
                    .connections
                    .directory()
                    .get_computer(&talos_auth::Actor::regular("user-1"), node_id)
                    .await
                    .unwrap();
                if info.available {
                    return info;
                }
                tokio::task::yield_now().await;
            }
        })
        .await
        .unwrap()
    }
}

fn persist_desktop_config(config: &Config) {
    std::fs::write(
        config.source_path(),
        serde_json::to_string_pretty(&crate::tests::fixture_config_json(config)).unwrap(),
    )
    .unwrap();
}

#[path = "desktop_ownership_tests.rs"]
mod ownership;

#[path = "desktop_native_job_identity_tests.rs"]
mod job_identity;

#[tokio::test]
async fn desktop_worker_identity_returns_local_system_info_without_server_or_enrollment() {
    use talos_app_server::AppServerApplication;

    let fixture = DesktopFixture::new().await;
    let host = fixture.host("Offline laptop");
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
    assert!(host.worker.lock().await.is_none());
    let expected = talos_types::DesktopWorkerIdentityResponse {
        system_info: fixture
            .runtime
            .worker
            .as_ref()
            .unwrap()
            .system_info()
            .clone(),
        node_id: Some("embedded".into()),
        control_plane_endpoint: Some(fixture.config.cloud.agent_base_url.clone()),
        control_plane_trusted_ca_pem: crate::desktop_enrollment::control_plane_trusted_ca_pem(
            &fixture.config.cloud,
        )
        .unwrap(),
    };
    let reply = tokio::time::timeout(
        std::time::Duration::from_secs(1),
        host.dispatch(
            &Actor::regular("anonymous"),
            talos_app_protocol::requests::ClientRequest::decode("desktop/workerIdentity", None)
                .unwrap(),
        ),
    )
    .await
    .expect("local identity must not wait for the disconnected Server")
    .unwrap();
    assert_eq!(reply.body, serde_json::to_value(&expected).unwrap());
    assert_eq!(
        serde_json::from_value::<talos_types::DesktopWorkerIdentityResponse>(reply.body).unwrap(),
        expected
    );
    fixture.runtime.shutdown().await.unwrap();
}

#[tokio::test]
async fn desktop_enrollment_registers_reuses_renamed_uuid_and_recovers_credentials() {
    let fixture = DesktopFixture::new().await;
    // A role or proximity alone never makes an authenticated user the Computer owner.
    for actor in [
        Actor::regular("user-1"),
        Actor::regular("administrator").with_role(UserRole::Admin),
    ] {
        let error = fixture
            .runtime
            .service
            .workspace_info(
                &actor,
                talos_types::WorkspaceInfoRequest {
                    node_id: Some("embedded".into()),
                },
            )
            .await
            .unwrap_err();
        assert_eq!(error.error_code(), ErrorCode::PermissionDenied);
    }
    let host = Arc::new(fixture.host("Original laptop"));
    assert!(host
        .enroll_worker(None, None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Unauthenticated));
    fixture.login("user-1");
    let identity = host.enroll_worker(None, None).await.unwrap();
    assert_eq!(
        &identity.system_info,
        fixture.runtime.worker.as_ref().unwrap().system_info()
    );
    let trust = fixture
        .config
        .cloud
        .agent_trusted_ca_file
        .as_deref()
        .unwrap();
    let pem = talos_service::read_trusted_ca(Some(trust))
        .unwrap()
        .unwrap();
    assert_eq!(
        identity
            .control_plane_trusted_ca_pem
            .as_deref()
            .map(str::as_bytes),
        Some(pem.as_slice())
    );
    let node_id = identity.node_id.clone().unwrap();
    use talos_app_server::AppServerApplication;
    let reply = host
        .dispatch(
            &Actor::regular("anonymous"),
            talos_app_protocol::requests::ClientRequest::decode("desktop/workerIdentity", None)
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(reply.body, serde_json::to_value(&identity).unwrap());
    let denied = host
        .dispatch(
            &Actor::regular("user-2").with_access_token("user-2"),
            talos_app_protocol::requests::ClientRequest::decode(
                "desktop/workerEnroll",
                Some(serde_json::json!({"nodeId": null})),
            )
            .unwrap(),
        )
        .await;
    assert!(matches!(denied, Err(error) if error.code == ErrorCode::Unauthenticated));
    let info = fixture.registered(&node_id).await;
    assert_eq!(info.system_info.as_ref(), Some(&identity.system_info));
    assert_eq!(info.display_name, "Original laptop");
    assert_eq!(info.endpoint, None);
    assert!(info.available);
    assert!(fixture.config.talos_paths().sqlite_db.exists());
    let context = agent_protocol::EnvironmentContext {
        user_id: "user-1".into(),
        username: None,
        workspace_id: None,
    };
    let local = fixture
        .runtime
        .coordinator
        .node_environment("embedded", "user-1")
        .await
        .unwrap();
    // Server-owned registration relays HTTP requests to the same protected Worker instance.
    let relay_http = reqwest::Client::new();
    let create_req = talos_app_protocol::requests::ClientRequestParams::FsDirectoryCreate(
        talos_types::FsDirectoryCreateRequest {
            node_id: None,
            parent: fixture.home.path().into(),
            name: "same-worker".into(),
        },
    );
    let relay_status = tokio::time::timeout(std::time::Duration::from_secs(10), async {
        loop {
            let resp = relay_http
                .post(format!(
                    "{}/v1/app/request",
                    fixture.config.cloud.agent_base_url
                ))
                .bearer_auth("user-1")
                .header("x-talos-computer", &node_id)
                .json(&create_req)
                .send()
                .await
                .unwrap();
            if resp.status() != reqwest::StatusCode::SERVICE_UNAVAILABLE {
                break resp.status();
            }
            tokio::time::sleep(std::time::Duration::from_millis(15)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(relay_status, reqwest::StatusCode::OK);
    let directory = talos_types::FsDirectoryReadRequest {
        node_id: None,
        path: Some(fixture.home.path().join("same-worker")),
    };
    assert!(local
        .read_directory(context.clone(), directory.clone())
        .await
        .is_ok());
    let yaml = std::fs::read_to_string(fixture.config.source_path()).unwrap();
    assert!(yaml.contains(&node_id));
    let saved = YamlConfigStore::new(fixture.config.source_path())
        .load_agent_node()
        .unwrap()
        .runner
        .unwrap();
    let secret = std::fs::read_to_string(&saved.credential_file).unwrap();
    assert!(!yaml.contains(&secret));
    assert!(!serde_json::to_string(&identity).unwrap().contains(&secret));

    fixture
        .connections
        .directory()
        .rename_computer(
            &talos_auth::Actor::regular("user-1"),
            talos_types::RenameComputerRequest {
                node_id: node_id.clone(),
                display_name: "User renamed laptop".into(),
            },
        )
        .await
        .unwrap();
    host.stop_registration().await.unwrap();
    assert!(!host.rpc.is_finished());
    assert!(local
        .read_directory(context.clone(), directory.clone())
        .await
        .is_ok());
    let after_stop = relay_http
        .post(format!(
            "{}/v1/app/request",
            fixture.config.cloud.agent_base_url
        ))
        .bearer_auth("user-1")
        .header("x-talos-computer", &node_id)
        .json(&talos_app_protocol::requests::ClientRequestParams::FsDirectoryRead(directory))
        .send()
        .await
        .unwrap();
    assert_eq!(
        after_stop.status(),
        reqwest::StatusCode::SERVICE_UNAVAILABLE
    );
    let restarted = fixture.host("Changed hostname");
    assert_eq!(restarted.enroll_worker(None, None).await.unwrap(), identity);
    assert_eq!(
        fixture.registered(&node_id).await.display_name,
        "User renamed laptop"
    );
    restarted.stop_registration().await.unwrap();
    std::fs::remove_file(&saved.credential_file).unwrap();
    assert!(restarted.enroll_worker(None, None).await.is_err());
    assert_eq!(
        restarted
            .enroll_worker(Some(node_id.clone()), None)
            .await
            .unwrap(),
        identity
    );
    fixture.registered(&node_id).await;
    let cleared = restarted
        .dispatch(
            &Actor::regular("anonymous"),
            talos_app_protocol::requests::ClientRequest::decode("auth/session/clear", None)
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(cleared.body, serde_json::json!({"success": true}));
    assert!(CloudSessionCache::for_talos_home(fixture.home.path())
        .load_candidate(CloudSessionCache::now_ms())
        .unwrap()
        .is_none());
    assert!(fixture
        .connections
        .directory()
        .get_computer(&talos_auth::Actor::regular("user-1"), &node_id)
        .await
        .unwrap()
        .lease_expires_at
        .is_none());
    fixture.login("user-2");
    assert!(restarted.enroll_worker(None, None).await.is_err());
    let nodes = fixture
        .connections
        .directory()
        .list_computers(
            &talos_auth::Actor::regular("user-1"),
            talos_types::ComputerListRequest {
                query: None,
                cursor: None,
                limit: Some(100),
            },
        )
        .await
        .unwrap();
    assert_eq!(nodes.data.len(), 1);
    // Exercise the actual bootstrap JSONL path, including omitted and explicit-null params.
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (mut client, server_io) = tokio::io::duplex(16 * 1024);
    let (reader, writer) = tokio::io::split(server_io);
    let server_task = tokio::spawn(talos_app_server::run_jsonl(
        reader,
        writer,
        host.clone(),
        Arc::new(talos_app_server::AuthServiceCredentialValidator::new(
            Arc::new(TestAuth),
            host.account.clone(),
        )),
        talos_app_server::AppServerConfig {
            auth_enabled: true,
            ..Default::default()
        },
    ));
    let initialize = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "client_info": { "name": "desktop", "version": "test", "kind": "desktop" },
        "capabilities": { "protocol_version": talos_app_protocol::version::ProtocolVersion::CURRENT, "supports_server_requests": false, "supports_event_replay": true }
    }});
    let frames = format!(
        "{initialize}\n{}\n{}\n",
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "desktop/workerIdentity"}),
        serde_json::json!({"jsonrpc": "2.0", "id": 3, "method": "desktop/workerIdentity", "params": null})
    );
    client.write_all(frames.as_bytes()).await.unwrap();
    client.shutdown().await.unwrap();
    let mut output = String::new();
    client.read_to_string(&mut output).await.unwrap();
    server_task.await.unwrap().unwrap();
    let responses: Vec<serde_json::Value> = output
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let response = responses
        .iter()
        .find(|response| response["id"] == 3)
        .unwrap();
    assert_eq!(
        response["result"]["data"],
        serde_json::to_value(&identity).unwrap()
    );
    assert!(!output.contains(&secret));
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn desktop_observes_revoked_saved_registration_and_recovers_same_uuid() {
    use talos_app_server::AppServerApplication;
    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let first = fixture.host("Laptop");
    let identity = first.enroll_worker(None, None).await.unwrap();
    let node_id = identity.node_id.clone().unwrap();
    fixture.registered(&node_id).await;
    first.stop_registration().await.unwrap();
    fixture
        .connections
        .directory()
        .rotate_credential(
            &talos_auth::Actor::regular("user-1"),
            &node_id,
            CloudSessionCache::now_ms() / 1000 + 3600,
        )
        .await
        .unwrap();
    let restored = Arc::new(fixture.host("Changed hostname"));
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt};
    let (client, peer) = tokio::io::duplex(16 * 1024);
    let (reader, mut requests) = tokio::io::split(client);
    let mut replies = tokio::io::BufReader::new(reader).lines();
    let (reader, writer) = tokio::io::split(peer);
    let host_task = tokio::spawn(talos_app_server::run_jsonl(
        reader,
        writer,
        restored.clone(),
        Arc::new(talos_app_server::AuthServiceCredentialValidator::new(
            Arc::new(TestAuth),
            restored.account.clone(),
        )),
        talos_app_server::AppServerConfig {
            auth_enabled: true,
            ..Default::default()
        },
    ));
    let initialize = serde_json::json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {
        "client_info": { "name": "desktop", "version": "test", "kind": "desktop" },
        "capabilities": { "protocol_version": talos_app_protocol::version::ProtocolVersion::CURRENT, "supports_server_requests": false, "supports_event_replay": true }
    }});
    requests
        .write_all(format!("{initialize}\n").as_bytes())
        .await
        .unwrap();
    replies.next_line().await.unwrap().unwrap();
    let mut failures = restored.subscribe_worker_failures().unwrap();
    assert!(restored.enroll_worker(None, None).await.is_err());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while failures.borrow().is_none() {
            failures.changed().await.unwrap();
        }
    })
    .await
    .unwrap();
    let notification = tokio::time::timeout(std::time::Duration::from_secs(5), async {
        loop {
            let line = replies.next_line().await.unwrap().unwrap();
            let notification: serde_json::Value = serde_json::from_str(&line).unwrap();
            match notification["method"].as_str() {
                Some("desktop/worker/failed") => break notification,
                Some("desktop/worker/ready") => {}
                other => panic!("Unexpected lifecycle notice: {other:?}"),
            }
        }
    })
    .await
    .unwrap();
    let error: talos_error::ApiError =
        serde_json::from_value(notification["params"].clone()).unwrap();
    assert_eq!(error, failures.borrow().clone().unwrap());
    assert!(matches!(
        failures.borrow().as_ref().unwrap().code,
        ErrorCode::Unauthenticated | ErrorCode::PermissionDenied
    ));
    assert!(CloudSessionCache::for_talos_home(fixture.home.path())
        .load_candidate(CloudSessionCache::now_ms())
        .unwrap()
        .is_some());
    assert_eq!(
        restored.enroll_worker(Some(node_id), None).await.unwrap(),
        identity
    );
    restored.stop_registration().await.unwrap();
    assert!(failures.borrow().is_none());
    requests.shutdown().await.unwrap();
    host_task.await.unwrap().unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn desktop_pending_first_enrollment_requires_explicit_owned_uuid() {
    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let created = fixture
        .connections
        .directory()
        .create_computer(
            &talos_auth::Actor::regular("user-1"),
            talos_types::CreateNodeRequest {
                display_name: "Lost response computer".into(),
                owner_user_id: Some("user-1".into()),
                endpoint: None,
                credential_expires_at: CloudSessionCache::now_ms() / 1000 + 3600,
            },
        )
        .await
        .unwrap();
    let store = YamlConfigStore::new(fixture.config.source_path());
    store.begin_node_enrollment(None).unwrap();
    assert!(fixture.home.path().join(".worker-state.json").exists());
    assert!(fixture.home.path().join(".worker-state.lock").exists());
    // Reopen host persistence after the unconfirmed CreateNode response.
    let store = YamlConfigStore::new(fixture.config.source_path());
    let host = fixture.host("Renamed host");
    assert!(host
        .enroll_worker(None, None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(store.load_agent_node().unwrap().runner.is_none());
    let identity = host
        .enroll_worker(Some(created.node.node_id.clone()), None)
        .await
        .unwrap();
    assert_eq!(
        identity.node_id.as_deref(),
        Some(created.node.node_id.as_str())
    );
    assert!(!store.node_enrollment_pending().unwrap());
    assert!(!fixture.home.path().join(".worker-state.json").exists());
    assert!(!fixture.home.path().join(".worker-state.lock").exists());
    fixture.registered(&created.node.node_id).await;
    host.stop_registration().await.unwrap();
    assert_eq!(
        fixture
            .connections
            .directory()
            .list_computers(
                &talos_auth::Actor::regular("user-1"),
                talos_types::ComputerListRequest {
                    query: None,
                    cursor: None,
                    limit: Some(100),
                },
            )
            .await
            .unwrap()
            .data
            .len(),
        1
    );
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn deleted_desktop_registration_preserves_local_worker_and_explicitly_enrolls_new_uuid() {
    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let host = fixture.host("Disposable laptop");
    let old = host
        .enroll_worker(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    fixture.registered(&old).await;
    let proof = fixture.home.path().join("keep-workspace.txt");
    std::fs::write(&proof, "retained").unwrap();
    fixture
        .runtime
        .service
        .nodes
        .delete_computer(
            &Actor::regular("user-1").with_access_token("user-1"),
            talos_types::DeleteComputerRequest {
                node_id: old.clone(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        YamlConfigStore::new(fixture.config.source_path())
            .removed_registration_owner()
            .unwrap()
            .as_deref(),
        Some("user-1")
    );
    assert_eq!(
        fixture.runtime.host.local_computer_id().await.unwrap(),
        "embedded"
    );
    assert!(!host.rpc.is_finished());
    let new = host
        .enroll_worker(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    assert_ne!(new, old);
    fixture.registered(&new).await;
    let deleted = fixture
        .runtime
        .host
        .stores
        .storage
        .query(
            "SELECT owner_user_id FROM agent_nodes WHERE node_id = ? AND revoked<>0",
            &[&old],
        )
        .await
        .unwrap();
    assert_eq!(
        deleted
            .first()
            .unwrap()
            .get_string("owner_user_id")
            .as_deref(),
        Some("user-1")
    );
    assert_eq!(std::fs::read_to_string(proof).unwrap(), "retained");
    assert_eq!(
        fixture
            .connections
            .directory()
            .get_computer(&talos_auth::Actor::regular("user-1"), &old)
            .await
            .unwrap_err()
            .error_code(),
        ErrorCode::ResourceNotFound
    );
    assert!(!host.rpc.is_finished());
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown_host().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[cfg(unix)]
#[tokio::test]
async fn embedded_shutdown_retires_browser_ipc_before_returning() {
    let fixture = DesktopFixture::new().await;
    let browser = fixture.runtime.worker.as_ref().unwrap().browser();
    let socket = browser.start_ipc(fixture.home.path()).await.unwrap();
    assert!(tokio::net::UnixStream::connect(&socket).await.is_ok());
    fixture.runtime.shutdown().await.unwrap();
    assert!(browser.shutdown_token().is_cancelled());
    assert!(!socket.exists());
    assert!(!socket.parent().unwrap().exists());
    assert!(tokio::net::UnixStream::connect(&socket).await.is_err());
    fixture.runtime.shutdown_host().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn retained_metadata_and_identity_do_not_wait_for_registration_retirement() {
    use talos_app_protocol::{
        requests::{ClientRequest, ClientRequestParams},
        ClientMethod,
    };
    use talos_app_server::AppServerApplication;
    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let host = fixture.host("Local metadata");
    let registered = host
        .enroll_worker(None, None)
        .await
        .unwrap()
        .node_id
        .unwrap();
    let retirement = fixture.runtime.host.registration_retirement.lock().await;
    YamlConfigStore::new(fixture.config.source_path())
        .mark_registration_removed(&registered, "user-1")
        .unwrap();
    let actor = Actor::regular("user-1").with_access_token("user-1");
    tokio::time::timeout(std::time::Duration::from_secs(1), async {
        let identity = host
            .dispatch(
                &actor,
                ClientRequest {
                    computer_id: None,
                    method: ClientMethod::DesktopWorkerIdentity,
                    params: ClientRequestParams::DesktopWorkerIdentity(Default::default()),
                },
            )
            .await
            .unwrap();
        assert_eq!(identity.body["nodeId"], "embedded");
        assert_eq!(
            fixture
                .runtime
                .host
                .local_computer_for_client(&actor)
                .await
                .unwrap(),
            Some("embedded".into())
        );
        fixture
            .runtime
            .service
            .list_sessions(
                &actor,
                talos_types::SessionListRequest {
                    include_agent_identity: false,
                    agent_id: None,
                    node_id: Some("embedded".into()),
                    limit: None,
                    offset: None,
                    project_id: None,
                },
            )
            .await
            .unwrap();
        fixture
            .runtime
            .service
            .list_projects(
                &actor,
                talos_types::ProjectListRequest {
                    node_id: Some("embedded".into()),
                },
            )
            .await
            .unwrap();
        fixture
            .runtime
            .service
            .local_computer(&actor)
            .await
            .unwrap();
    })
    .await
    .expect("retained reads must not await registration cleanup");
    drop(retirement);
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn desktop_sign_out_releases_worker_lock_before_shared_sync_cleanup() {
    use talos_app_protocol::requests::ClientRequest;
    use talos_app_server::AppServerApplication;

    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let host = fixture.host("Desktop");
    let registration = host.worker.lock().await;
    let anonymous = Actor::regular("anonymous");
    let clear = host.dispatch(
        &anonymous,
        ClientRequest::decode("auth/session/clear", None).unwrap(),
    );
    tokio::pin!(clear);
    assert!(futures_util::poll!(&mut clear).is_pending());
    assert!(!host.host.account_connections_allowed("user-1"));

    // Model Sync enable holding its lifecycle lock while it needs the Worker.
    // The first suspend has finished and sign-out is waiting for registration.
    let lifecycle = host.host.lifecycle.try_lock().unwrap();
    drop(registration);
    assert!(futures_util::poll!(&mut clear).is_pending());
    assert!(host.worker.try_lock().is_ok());

    let actor = Actor::regular("user-1").with_access_token("user-1");
    let enroll = host.dispatch(
        &actor,
        ClientRequest::decode("desktop/workerEnroll", Some(serde_json::json!({}))).unwrap(),
    );
    tokio::pin!(enroll);
    assert!(futures_util::poll!(&mut enroll).is_pending());

    drop(lifecycle);
    assert_eq!(
        clear.await.unwrap().body,
        serde_json::json!({"success": true})
    );
    assert!(matches!(enroll.await, Err(error) if error.code == ErrorCode::Unauthenticated));
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}

#[tokio::test]
async fn signed_in_desktop_routes_local_and_remote_agent_management_through_computer_scope() {
    use crate::connections_session::{ConnectionLeaseUpdate, RelayTlsTrust};
    use talos_app_protocol::requests::ClientRequest;
    use talos_app_server::AppServerApplication;

    let fixture = DesktopFixture::new().await;
    fixture.login("user-1");
    let host = Arc::new(fixture.host("Desktop"));
    let local_identity = host.enroll_worker(None, None).await.unwrap();
    let local_node_id = local_identity.node_id.clone().unwrap();
    fixture.registered(&local_node_id).await;

    // Stand up a second remote Computer owned by user-1 on the same ConnectionsServer.
    let remote_home = tempfile::Builder::new()
        .prefix(".talos-remote-agent-test-")
        .tempdir_in(std::env::var_os("HOME").unwrap())
        .unwrap();
    let remote_paths = TalosPaths::from_home(remote_home.path().to_path_buf());
    remote_paths.ensure_base_dirs().unwrap();
    let mut remote_config = Config::default().with_runtime_paths(remote_paths);
    remote_config.apply_derived_paths();
    remote_config.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        name: remote_config.llm.model.clone(),
        context_window: 32768,
        ..talos_config::ProviderModelConfig::new(remote_config.llm.model.clone())
    }];
    remote_config.cloud = fixture.config.cloud.clone();
    let actor = Actor::regular("user-1").with_access_token("user-1");
    let directory = fixture.connections.directory().clone();
    let created = directory
        .create_computer(
            &actor,
            talos_types::CreateNodeRequest {
                display_name: "Remote Computer".into(),
                endpoint: None,
                owner_user_id: None,
                credential_expires_at: chrono::Utc::now().timestamp() + 3600,
            },
        )
        .await
        .unwrap();
    let credential = talos_types::ConnectionAuth {
        node_id: created.credential.node_id,
        token: created.credential.token,
    };
    let registration = directory
        .register(
            &credential,
            talos_types::ConnectionRegisterRequest { system_info: None },
        )
        .await
        .unwrap();
    let remote_cred_file = remote_home.path().join("remote-credential");
    std::fs::write(&remote_cred_file, &credential.token).unwrap();
    remote_config.agent_node.runner = Some(talos_config::AgentNodeRunnerConfig {
        transport: None,
        node_id: credential.node_id.clone(),
        control_plane_endpoint: fixture.config.cloud.agent_base_url.clone(),
        credential_file: remote_cred_file,
        trusted_ca_file: fixture.config.cloud.agent_trusted_ca_file.clone(),
    });
    persist_desktop_config(&remote_config);
    let mut remote_runtime = crate::build_application_runtime_with_migration_dir(
        remote_config.clone(),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    remote_runtime.auth_service = Arc::new(TestAuth);
    *remote_runtime.host.local_owner.write().unwrap() = Some(actor.user_id.clone());
    let (_lease_tx, leases) = tokio::sync::watch::channel(Some(ConnectionLeaseUpdate {
        auth: talos_types::ConnectionAuth {
            node_id: credential.node_id.clone(),
            token: registration.lease_token,
        },
        owner_user_id: actor.user_id.clone(),
        lease_expires_at: registration.lease_expires_at,
    }));
    let remote_http = talos_gateway_http::HttpServer::new(
        remote_runtime.service.clone(),
        remote_runtime.event_service.clone(),
        Arc::new(TestAuth),
        remote_config,
        "127.0.0.1",
        0,
    )
    .with_auth_disabled(false)
    .router();
    let remote_stop = CancellationToken::new();
    let remote_relay = crate::relay_host::spawn_with_media(
        fixture.config.cloud.agent_base_url.clone(),
        RelayTlsTrust::default(),
        leases,
        remote_http,
        None,
        remote_stop.clone(),
    );
    fixture.registered(&credential.node_id).await;

    for (target_node, agent_id, agent_name) in [
        (local_node_id.as_str(), "local-bot", "Local Bot"),
        (credential.node_id.as_str(), "remote-bot", "Remote Bot"),
    ] {
        let providers_resp = tokio::time::timeout(std::time::Duration::from_secs(10), async {
            loop {
                match host
                    .dispatch(
                        &actor,
                        ClientRequest::decode(
                            "agentProvider/list",
                            Some(serde_json::json!({"nodeId": target_node})),
                        )
                        .unwrap(),
                    )
                    .await
                {
                    Ok(resp) => break resp,
                    Err(err) if err.code == ErrorCode::ServiceUnavailable => {
                        tokio::time::sleep(std::time::Duration::from_millis(20)).await;
                    }
                    Err(err) => panic!("agentProvider/list on {target_node} failed: {err:?}"),
                }
            }
        })
        .await
        .unwrap();
        let providers: talos_types::AgentProviderListResponse =
            serde_json::from_value(providers_resp.body).unwrap();
        assert!(providers
            .data
            .iter()
            .any(|p| p.provider_kind == talos_types::AgentProviderKind::Kernel && p.available));

        let created_resp = host
            .dispatch(
                &actor,
                ClientRequest::decode(
                    "agent/create",
                    Some(serde_json::json!({
                        "agentRef": {"nodeId": target_node, "agentId": agent_id},
                        "name": agent_name,
                        "enabled": true,
                        "description": "",
                        "providerKind": "kernel",
                        "avatar": {"type": "preset", "shape": "orbit", "color": "blue"}
                    })),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let created_agent: talos_types::AgentInfo =
            serde_json::from_value(created_resp.body).unwrap();
        assert_eq!(created_agent.summary.agent_ref.node_id, target_node);
        assert_eq!(created_agent.summary.agent_ref.agent_id, agent_id);

        let list_resp = host
            .dispatch(
                &actor,
                ClientRequest::decode(
                    "agent/list",
                    Some(serde_json::json!({"nodeId": target_node})),
                )
                .unwrap(),
            )
            .await
            .unwrap();
        let listed: talos_types::AgentListResponse =
            serde_json::from_value(list_resp.body).unwrap();
        assert!(listed
            .data
            .iter()
            .any(|a| a.agent_ref.node_id == target_node && a.agent_ref.agent_id == agent_id));
        assert!(listed
            .data
            .iter()
            .all(|a| a.agent_ref.node_id == target_node));
    }

    remote_stop.cancel();
    let _ = remote_relay.await;
    remote_runtime.shutdown().await.unwrap();
    host.stop_registration().await.unwrap();
    fixture.runtime.shutdown().await.unwrap();
    fixture.stop.cancel();
    fixture.server.await.unwrap().unwrap();
}
