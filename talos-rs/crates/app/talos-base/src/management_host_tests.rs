use crate::application_host::{ApplicationHost, ApplicationStores, ProductRelayTask};
use std::sync::Arc;
use talos_auth::{AuthService, CloudAuthService, OpenModeUserService};
use talos_config::Config;
use talos_router::{Router, RouterImpl};
use talos_service::coordinator::Coordinator;
use talos_service::{NodeAccess, TalosService, TimelineEventService};
use talos_store::node::SqliteNodeStore;
use talos_store::project::{ProjectStore, SqliteProjectStore};
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_types::RuntimePolicy;
use tokio_util::sync::CancellationToken;

async fn test_host(
    runtime_policy: RuntimePolicy,
    local_owner: Option<&str>,
) -> (Arc<ApplicationHost>, CancellationToken) {
    let storage = talos_store::in_memory_storage().await.unwrap();
    let sessions_impl = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let nodes_impl = Arc::new(SqliteNodeStore::new(&storage));
    let projects_impl = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let session_store: Arc<dyn SessionStore> = sessions_impl.clone();
    let project_store: Arc<dyn ProjectStore> = projects_impl;
    let router: Arc<dyn Router> = Arc::new(RouterImpl::new());
    let coordinator = Arc::new(Coordinator::new(
        router,
        session_store.clone(),
        nodes_impl.clone(),
    ));
    let config = Config::default();
    let auth_service: Arc<dyn AuthService> =
        Arc::new(CloudAuthService::new(config.cloud.api_base_url.clone()));
    let service = Arc::new(
        TalosService::new(
            coordinator,
            NodeAccess::local(nodes_impl.clone(), Default::default()),
            session_store,
            project_store,
            Arc::new(TimelineEventService::new()),
            config.clone(),
            auth_service.clone(),
            Arc::new(OpenModeUserService),
        )
        .with_runtime_policy(runtime_policy),
    );
    let stop = CancellationToken::new();
    let task_stop = stop.clone();
    let relay_task = ProductRelayTask {
        handle: tokio::spawn(async move { task_stop.cancelled().await }),
        stop: stop.clone(),
    };
    let host = Arc::new_cyclic(|self_weak| ApplicationHost {
        registration_policy: crate::ComputerRegistration::Enabled,
        self_weak: self_weak.clone(),
        computer_directory: Default::default(),
        registration_retirement: Default::default(),
        product_router: axum::Router::new(),
        product_relay: tokio::sync::Mutex::new(Some(relay_task)),
        config,
        runtime_policy,
        stores: Arc::new(ApplicationStores {
            storage,
            sessions: sessions_impl,
            nodes: nodes_impl,
        }),
        auth_service,
        service,
        execution: None,
        connections_session: Default::default(),
        registration_failures: tokio::sync::watch::channel(None).0,
        local_owner: std::sync::RwLock::new(local_owner.map(str::to_owned)),
        tokens: Default::default(),
        lifecycle: Default::default(),
        agent_inventory: Default::default(),
        background: Default::default(),
    });
    (host, stop)
}

#[tokio::test]
async fn non_owner_stop_account_preserves_shared_server_product_relay() {
    let (host, stop) = test_host(RuntimePolicy::SharedServer, Some("alice")).await;

    host.stop_account("bob").await.unwrap();
    assert!(
        !stop.is_cancelled(),
        "non-owner logout must not cancel the Managed host outbound Relay WSS"
    );
    assert!(host.product_relay.lock().await.is_some());

    host.stop_account("alice").await.unwrap();
    assert!(
        stop.is_cancelled(),
        "owner logout should stop the Managed host outbound Relay WSS"
    );
    assert!(host.product_relay.lock().await.is_none());
}

#[tokio::test]
async fn personal_desktop_stop_account_stops_product_relay_for_any_account() {
    let (host, stop) = test_host(RuntimePolicy::PersonalDesktop, Some("alice")).await;

    host.stop_account("bob").await.unwrap();
    assert!(
        stop.is_cancelled(),
        "Personal node stop_account must stop its outbound Relay WSS"
    );
    assert!(host.product_relay.lock().await.is_none());
}
