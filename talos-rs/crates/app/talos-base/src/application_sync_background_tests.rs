use super::*;
use std::{path::Path, time::Duration};
use talos_config::{Config, TalosPaths};

#[cfg(feature = "server")]
#[tokio::test]
async fn account_maintenance_reuses_auth_context_and_records_owned_lifetime() {
    use axum::{extract::State, response::IntoResponse, routing::post, Json, Router};
    use serde_json::{json, Value};
    #[derive(Clone)]
    struct CloudFixture {
        requests: tokio::sync::mpsc::UnboundedSender<String>,
        server_failure: std::sync::Arc<std::sync::atomic::AtomicBool>,
    }
    let home = tempfile::tempdir().unwrap();
    let log_file = home.path().join("lifecycle.log");
    let logging = talos_logging::init_with_config(
        talos_logging::LoggingConfig {
            file: Some(log_file.to_string_lossy().into()),
            stdout: false,
            rotation: None, // Keep diagnostic-only fixtures on their explicit single-file sink.
            ..Default::default()
        },
        "UTC",
    )
    .unwrap();
    let (requests, mut observed) = tokio::sync::mpsc::unbounded_channel();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = snapshot_config(home.path());
    config.common.cloud.api_base_url = format!("http://{}", listener.local_addr().unwrap());
    // A regular central-server account has no Worker to enroll and H is disabled:
    // successful initialization is observable without any external dependencies.
    config.sync.enabled = Some(false);
    config.server.control_plane = Some(talos_config::AgentNodeControlConfig {
        bind_address: "127.0.0.1:0".into(),
        tls_certificate_file: home.path().join("unused.crt"),
        tls_private_key_file: home.path().join("unused.key"),
    });
    let mut persisted = serde_json::to_value(&config).unwrap();
    persisted["common"]["logging"]
        .as_object_mut()
        .unwrap()
        .remove("file");
    persisted["management"]["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(
        config.source_path(),
        serde_json::to_vec(&persisted).unwrap(),
    )
    .unwrap();
    let app = Router::new().route("/v1/auth/introspect", post(
        |State(fixture): State<CloudFixture>, Json(request): Json<Value>| async move {
            fixture.requests.send(request["token"].as_str().unwrap().into()).unwrap();
            if request["token"] == "transient-credential" {
                return axum::http::StatusCode::SERVICE_UNAVAILABLE.into_response();
            }
            if request["token"] == "recovering-credential" && fixture.server_failure.swap(false, std::sync::atomic::Ordering::SeqCst) {
                return axum::http::StatusCode::INTERNAL_SERVER_ERROR.into_response();
            }
            Json(json!({"active": request["token"] != "rejected-credential",
                "user":{"user_id":"idle-account","email":"test@example.invalid","username":"test","role":if request["token"] == "pending-enrollment" {"admin"} else {"user"},"type":"free","status":"active"},
                "capabilities":{"is_admin":request["token"] == "pending-enrollment","role":if request["token"] == "pending-enrollment" {"admin"} else {"user"},"scopes":[]},
                "entitlement":{"can_use":true,"plan":"free","reason":null},"expires_at_ms":null})).into_response()
        })).with_state(CloudFixture {
            requests,
            server_failure: std::sync::Arc::new(std::sync::atomic::AtomicBool::new(true)),
        });
    let server = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    let runtime = crate::build_application_runtime_with_migration_dir(
        config,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    let actor = Actor::regular("idle-account").with_access_token("initial-credential");
    runtime.service.resume_account_host(&actor);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), observed.recv())
            .await
            .unwrap()
            .unwrap(),
        "initial-credential"
    );
    for _ in 0..20 {
        runtime.service.resume_account_host(&actor);
        runtime.service.sync_status(&actor).await.unwrap();
    }
    assert!(
        tokio::time::timeout(Duration::from_millis(200), observed.recv())
            .await
            .is_err(),
        "repeated status/restoration calls must reuse Auth's verified context"
    );
    let refreshed = Actor::regular(&actor.user_id).with_access_token("new-credential");
    // Initial admission has no existing Auth refresh task to recover an outage.
    // The same credential must recover without another resume or lifecycle event.
    let recovering = Actor::regular(&actor.user_id).with_access_token("recovering-credential");
    runtime.service.resume_account_host(&recovering);
    for _ in 0..2 {
        assert_eq!(
            tokio::time::timeout(Duration::from_secs(7), observed.recv())
                .await
                .expect("temporary Cloud500 must retry after five seconds")
                .unwrap(),
            "recovering-credential"
        );
    }
    tokio::time::timeout(Duration::from_secs(2), async {
        while runtime
            .host
            .failures
            .read()
            .unwrap()
            .contains_key(&actor.user_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the same credential must complete initialization after Cloud recovers");
    runtime.service.resume_account_host(&refreshed);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), observed.recv())
            .await
            .unwrap()
            .unwrap(),
        "new-credential"
    );
    // Lifecycle events reuse Auth's verified context instead of revalidating Cloud.
    runtime.host.notify_refresh(&actor.user_id);
    runtime.host.worker_failures.send_replace(None);
    let rejected = Actor::regular(&actor.user_id).with_access_token("rejected-credential");
    runtime.service.resume_account_host(&rejected);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), observed.recv())
            .await
            .unwrap()
            .unwrap(),
        "rejected-credential"
    );
    assert!(tokio::time::timeout(Duration::from_secs(6), observed.recv()).await.is_err(),
        "known authentication/permission rejection must await changed credentials or account state, without polling");
    let store = talos_config::YamlConfigStore::new(runtime.config.source_path());
    store.begin_node_enrollment(None).unwrap();
    let pending = Actor::regular(&actor.user_id)
        .with_role(talos_auth::UserRole::Admin)
        .with_access_token("pending-enrollment");
    runtime.service.resume_account_host(&pending);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), observed.recv())
            .await
            .unwrap()
            .unwrap(),
        "pending-enrollment"
    );
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if runtime
                .host
                .failures
                .read()
                .unwrap()
                .get(&actor.user_id)
                .is_some_and(|error| error.code == talos_error::ErrorCode::Conflict)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("uncertain enrollment must surface its recovery error");
    // A durable recovery barrier cannot be repaired by polling the remote service.
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert!(store.node_enrollment_pending().unwrap());
    store.cancel_node_creation().unwrap();
    // Recovery publishes a cleared Worker failure through the existing watch.
    // The unavailable test Gateway proves reconciliation resumed immediately.
    runtime.host.worker_failures.send_replace(None);
    tokio::time::timeout(Duration::from_secs(2), async {
        loop {
            if runtime
                .host
                .failures
                .read()
                .unwrap()
                .get(&actor.user_id)
                .is_some_and(|error| error.code == talos_error::ErrorCode::ServiceUnavailable)
            {
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("explicit recovery must wake terminal initialization without polling");
    store.cancel_node_creation().unwrap();
    runtime.service.resume_account_host(&refreshed);
    assert!(
        tokio::time::timeout(Duration::from_millis(200), observed.recv())
            .await
            .is_err(),
        "restoration and lifecycle events reuse an existing verified context"
    );
    let transient = Actor::regular(&actor.user_id).with_access_token("transient-credential");
    runtime.service.resume_account_host(&transient);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), observed.recv())
            .await
            .unwrap()
            .unwrap(),
        "transient-credential"
    );
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(7), observed.recv())
            .await
            .unwrap()
            .unwrap(),
        "transient-credential"
    );
    runtime.service.resume_account_host(&refreshed);
    tokio::time::timeout(Duration::from_secs(2), async {
        while runtime
            .host
            .failures
            .read()
            .unwrap()
            .contains_key(&actor.user_id)
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("changed credentials must resume the original supervisor promptly");
    runtime.shutdown_host().await.unwrap();
    runtime
        .worker_rpc
        .as_ref()
        .unwrap()
        .shutdown()
        .await
        .unwrap();
    runtime.resource_stop.cancel();
    runtime.automation.shutdown().await.unwrap();
    runtime.worker.as_ref().unwrap().shutdown().await.unwrap();
    runtime.auth_service.shutdown().await;
    server.abort();
    drop(logging);
    let log = std::fs::read_to_string(log_file).unwrap();
    assert_eq!(log.matches("Account host maintenance started").count(), 1);
    assert_eq!(log.matches("Account host maintenance stopped").count(), 1);
    assert!(log.contains("Account host initialized; waiting for lifecycle changes"));
    assert_eq!(
        log.matches("Cloud authorization refresh started").count(),
        4
    );
    assert_eq!(
        log.matches("Cloud authorization refresh stopped").count(),
        4
    );
    assert!(log.contains("account_host_initialization_failed"));
    assert!(log.contains("phase=VerifyAccount"));
    assert!(log.contains("phase=ReconcileWorkerAndBinding"));
    assert!(log.contains("wake_reason=TemporaryFailureRetry"));
    assert!(log.contains("elapsed_ms="));
    assert_eq!(
        log.matches("code=Conflict").count(),
        1,
        "uncertain enrollment must wait for recovery rather than retry every five seconds"
    );
    assert!(log.contains("application failure"));
    assert!(
        !log.contains("initial-credential")
            && !log.contains("new-credential")
            && !log.contains("rejected-credential")
            && !log.contains("pending-enrollment")
            && !log.contains("transient-credential")
            && !log.contains("recovering-credential")
    );
}

#[tokio::test]
async fn status_snapshots_bypass_busy_lifecycles_and_maintenance_is_owned_and_coalesced() {
    let home = tempfile::Builder::new()
        .prefix(".talos-sync-status-")
        .tempdir_in(std::env::var_os("HOME").unwrap())
        .unwrap();
    let config = snapshot_config(home.path());
    let runtime = crate::build_application_runtime_with_migration_dir(
        config.clone(),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    let actor = Actor::regular("snapshot-account").with_access_token("fixture-token");
    let host = &runtime.host;
    let lifecycle = host.lifecycle.lock().await;
    let retirement = host.registration_retirement.lock().await;
    let before = std::fs::read(config.source_path()).unwrap();
    // Both lifecycle locks stay held throughout these assertions. The wall-clock
    // budget only guards deadlock, including concurrent full-suite startup load.
    let first = tokio::time::timeout(Duration::from_secs(3), runtime.service.sync_status(&actor))
        .await
        .expect("snapshot must not wait for lifecycle or retirement")
        .unwrap();
    assert!(host.background.lock().unwrap().tasks.is_empty());
    runtime.service.resume_account_host(&actor);
    let supervisor_id = host.background.lock().unwrap().tasks[&actor.user_id]
        .task
        .id();
    for _ in 0..20 {
        runtime.service.resume_account_host(&actor);
        let snapshot =
            tokio::time::timeout(Duration::from_secs(3), runtime.service.sync_status(&actor))
                .await
                .expect("polls must return while background work is stalled")
                .unwrap();
        assert_eq!(snapshot, first);
    }
    assert_eq!(host.background.lock().unwrap().tasks.len(), 1);
    let refreshed = Actor::regular(&actor.user_id).with_access_token("refreshed-fixture-token");
    runtime.service.resume_account_host(&refreshed);
    {
        let background = host.background.lock().unwrap();
        let refresh = &background.tasks[&actor.user_id];
        assert_eq!(refresh.task.id(), supervisor_id);
        assert_eq!(refresh.actor.borrow().access_token, refreshed.access_token);
    }
    assert_eq!(std::fs::read(config.source_path()).unwrap(), before);
    #[cfg(feature = "sync")]
    assert!(runtime.sync.saved_bindings().await.unwrap().is_empty());
    let pause = tokio::time::timeout(Duration::from_secs(3), host.pause_refresh(&actor.user_id))
        .await
        .expect("cancelling queued maintenance must not wait for lifecycle");
    for _ in 0..20 {
        runtime.service.resume_account_host(&actor);
    }
    assert!(host.background.lock().unwrap().tasks.is_empty());
    drop(pause);
    assert!(host.background.lock().unwrap().tasks.is_empty());
    runtime.service.resume_account_host(&actor);
    assert_eq!(host.background.lock().unwrap().tasks.len(), 1);
    let pause = host.suspend_refresh(&actor).await;
    host.schedule_active_refresh(&refreshed);
    assert!(host
        .background
        .lock()
        .unwrap()
        .suspended
        .contains_key(&actor.user_id));
    assert!(host.background.lock().unwrap().tasks.is_empty());
    runtime.service.resume_account_host(&actor);
    assert!(host.background.lock().unwrap().tasks.is_empty());
    drop(pause);
    runtime.service.resume_account_host(&actor);
    assert!(
        host.background.lock().unwrap().tasks.is_empty(),
        "late authenticated responses must not undo logout"
    );
    runtime.service.resume_account_host_after_login(&actor);
    assert_eq!(host.background.lock().unwrap().tasks.len(), 1);
    // Reproduce enrollment holding the Worker lock while a remote RPC is stalled.
    let pause = host.pause_refresh(&actor.user_id).await;
    drop(pause);
    let worker = runtime.worker_registration.clone();
    let (entered, ready) = tokio::sync::oneshot::channel();
    let task = tokio::spawn(async move {
        let _guard = worker.lock().await;
        entered.send(()).unwrap();
        std::future::pending::<()>().await;
    });
    ready.await.unwrap();
    host.background.lock().unwrap().tasks.insert(
        actor.user_id.clone(),
        RefreshTask {
            task,
            actor: tokio::sync::watch::channel(actor.clone()).0,
        },
    );
    let desktop = crate::desktop_application::DesktopApplication::new(
        &runtime,
        "shutdown fixture".into(),
        std::sync::Arc::new(talos_app_server::TalosApplicationAdapter::new(
            runtime.service.clone(),
            128,
        )),
        talos_app_server::DesktopHostBridge::new(),
    );
    use talos_app_server::AppServerApplication;
    tokio::time::timeout(
        Duration::from_secs(3),
        desktop.drain_background_tasks(Duration::from_secs(3)),
    )
    .await
    .expect("Desktop shutdown must cancel enrollment before locking its Worker")
    .unwrap();
    assert!(runtime.worker_registration.try_lock().is_ok());
    tokio::time::timeout(Duration::from_secs(3), runtime.shutdown_host())
        .await
        .expect("shutdown must cancel maintenance before draining Sync")
        .unwrap();
    assert!(host.background.lock().unwrap().tasks.is_empty());
    assert_eq!(runtime.service.sync_status(&actor).await.unwrap(), first);
    assert!(host.background.lock().unwrap().tasks.is_empty());
    runtime.service.resume_account_host(&actor);
    assert!(host.background.lock().unwrap().tasks.is_empty());
    drop(retirement);
    drop(lifecycle);
    runtime
        .worker_rpc
        .as_ref()
        .unwrap()
        .shutdown()
        .await
        .unwrap();
    runtime.resource_stop.cancel();
    runtime.automation.shutdown().await.unwrap();
    runtime.worker.as_ref().unwrap().shutdown().await.unwrap();
    drop(desktop);
    drop(runtime);

    // Cached-login startup owns initialization even when no status query occurs.
    let cache = talos_auth::CloudSessionCache::for_talos_home(home.path());
    let now = talos_auth::CloudSessionCache::now_ms();
    cache
        .store(&talos_auth::CloudSessionCacheEntry {
            schema_version: 2,
            cloud_api_base_url: config.common.cloud.api_base_url.clone(),
            access_token: "cached-fixture-token".into(),
            token_type: "Bearer".into(),
            expires_at_ms: Some(now + 60_000),
            last_used_at_ms: now,
            user: talos_auth::CloudSessionUserSnapshot {
                user_id: actor.user_id.clone(),
                username: "fixture".into(),
                email: None,
                role: talos_auth::UserRole::User,
                r#type: talos_auth::UserType::Free,
            },
        })
        .unwrap();
    let restarted = crate::build_application_runtime_with_migration_dir(
        config,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    assert!(restarted
        .host
        .background
        .lock()
        .unwrap()
        .tasks
        .contains_key(&actor.user_id));
    restarted.shutdown_host().await.unwrap();
    restarted
        .worker_rpc
        .as_ref()
        .unwrap()
        .shutdown()
        .await
        .unwrap();
    restarted.resource_stop.cancel();
    restarted.automation.shutdown().await.unwrap();
    restarted.worker.as_ref().unwrap().shutdown().await.unwrap();
}

#[cfg(feature = "sync")]
#[tokio::test]
async fn saved_document_transport_starts_while_worker_gateway_is_stalled() {
    document_transport_starts_while_worker_gateway_is_stalled(DocumentBinding::Retained).await;
}

#[cfg(feature = "sync")]
#[tokio::test]
async fn first_document_discovery_starts_while_worker_gateway_is_stalled() {
    document_transport_starts_while_worker_gateway_is_stalled(DocumentBinding::Undiscovered).await;
}

#[cfg(feature = "sync")]
enum DocumentBinding {
    Retained,
    Undiscovered,
}

#[cfg(feature = "sync")]
async fn document_transport_starts_while_worker_gateway_is_stalled(binding: DocumentBinding) {
    use axum::{routing::post, Json, Router};
    use serde_json::json;
    use talos_sync::{SyncBindParams, SyncScope};

    let home = tempfile::tempdir().unwrap();
    let auth = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let gateway = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let documents = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut config = snapshot_config(home.path());
    config.common.cloud.api_base_url = format!("http://{}", auth.local_addr().unwrap());
    config.common.cloud.agent_base_url = format!("https://{}", gateway.local_addr().unwrap());
    config.sync.enabled = Some(true);
    config.sync.hub_endpoint = format!("wss://{}/v1/sync", documents.local_addr().unwrap());
    let mut persisted = serde_json::to_value(&config).unwrap();
    persisted["common"]["logging"]
        .as_object_mut()
        .unwrap()
        .remove("file");
    persisted["management"]["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(
        config.source_path(),
        serde_json::to_vec(&persisted).unwrap(),
    )
    .unwrap();

    let auth = tokio::spawn(async move {
        axum::serve(auth, Router::new().route("/v1/auth/introspect", post(|| async {
            Json(json!({
                "active": true,
                "user": {"user_id": "account", "email": "test@example.invalid", "username": "test", "role": "user", "type": "free", "status": "active"},
                "capabilities": {"is_admin": false, "role": "user", "scopes": []},
                "entitlement": {"can_use": true, "plan": "free", "reason": null},
                "expires_at_ms": null
            }))
        }))).await.unwrap();
    });
    let runtime = crate::build_application_runtime_with_migration_dir(
        config,
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    let actor = Actor::regular("account").with_access_token("fixture-token");
    let verified = runtime.host.verified_actor(&actor).await.unwrap();
    if matches!(binding, DocumentBinding::Retained) {
        runtime
            .sync
            .bind_account(
                &verified,
                SyncBindParams {
                    scope: SyncScope {
                        hub_id: "saved-hub".into(),
                        account_id: actor.user_id.clone(),
                    },
                    source_user_id: actor.user_id.clone(),
                    computers: vec![],
                },
            )
            .await
            .unwrap();
    }
    runtime.service.resume_account_host(&actor);

    let (_worker_connection, _) = tokio::time::timeout(Duration::from_secs(3), gateway.accept())
        .await
        .expect("the Worker branch must start")
        .unwrap();
    let (_document_connection, _) =
        tokio::time::timeout(Duration::from_secs(3), documents.accept())
            .await
            .expect("saved document transport must dial while Worker TLS is stalled")
            .unwrap();
    if matches!(binding, DocumentBinding::Retained) {
        assert!(runtime
            .host
            .stores
            .handles
            .lock()
            .await
            .contains_key(&actor.user_id));
    }
    assert!(runtime.host.lifecycle.try_lock().is_err());

    runtime.shutdown_host().await.unwrap();
    runtime
        .worker_rpc
        .as_ref()
        .unwrap()
        .shutdown()
        .await
        .unwrap();
    runtime.resource_stop.cancel();
    runtime.automation.shutdown().await.unwrap();
    runtime.worker.as_ref().unwrap().shutdown().await.unwrap();
    auth.abort();
}

fn snapshot_config(home: &Path) -> Config {
    let paths = TalosPaths::from_home(home.into());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.server.gateway.auth = true;
    config.common.cloud.api_base_url = "http://127.0.0.1:9".into();
    config.common.cloud.agent_base_url = "https://127.0.0.1:9".into();
    config.worker.agent.kernel.tools.enable_mcp_tools = false;
    config.worker.llm.anthropic.models = vec![talos_config::ProviderModelConfig {
        reasoning_replay: Default::default(),
        reasoning_efforts: None,
        request_parameters: Default::default(),
        id: config.worker.llm.model.clone(),
        name: config.worker.llm.model.clone(),
        context_window: 32768,
        reasoning: false,
        reasoning_effort: Default::default(),
        speed: Default::default(),
        input: vec![],
        cost: Default::default(),
    }];
    let mut persisted = serde_json::to_value(&config).unwrap();
    persisted["common"]["logging"]
        .as_object_mut()
        .unwrap()
        .remove("file");
    persisted["management"]["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(
        config.source_path(),
        serde_json::to_vec(&persisted).unwrap(),
    )
    .unwrap();
    config
}

#[path = "application_sync_connection_tests.rs"]
mod connection_tests;
