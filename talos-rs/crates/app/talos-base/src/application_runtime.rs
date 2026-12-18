use std::path::Path;
use std::sync::Arc;

use talos_auth::{AuthService, CloudAuthService, OpenModeUserService, UserService};
use talos_config::Config;
use talos_coordinator::CoordinatorImpl;
use talos_error::TalosResult;
use talos_gateway::{Gateway, ServiceGateway};
use talos_router::{Binding, MatchRule, Router, RouterImpl};
use talos_service::{FileService, TalosService, TimelineEventService};
use talos_store::node::DatabaseAgentNodeStore;
use talos_store::project::{ProjectStore, StorageProjectStore};
use talos_store::session::{AgentExecutionStore, DatabaseSessionStore, SessionStore};

#[cfg(feature = "server")]
use talos_tools::AgentControl;
use talos_tools::ToolImageStore;
use talos_worker::{TalosWorker, TalosWorkerResources};

use super::{
    application_automation, application_storage, ApplicationAgentControl, TalosApplicationRuntime,
};

#[cfg(test)]
pub(crate) async fn build_application_runtime_with_migration_dir(
    config: Config,
    migration_dir: &Path,
) -> TalosResult<TalosApplicationRuntime> {
    let product = if config.agent_node.control_plane.is_some() {
        crate::LocalProduct::Server
    } else {
        crate::LocalProduct::AppServer
    };
    build_application_runtime_with_policy(
        config,
        Some(migration_dir),
        crate::SessionOwnershipPolicy::default(),
        product,
        Default::default(),
    )
    .await
}

pub(crate) async fn build_application_runtime_with_policy(
    config: Config,
    migration_dir: Option<&Path>,
    session_ownership: crate::SessionOwnershipPolicy,
    product: crate::LocalProduct,
    registration_policy: crate::ComputerRegistration,
) -> TalosResult<TalosApplicationRuntime> {
    let node_type = if product == crate::LocalProduct::Server {
        talos_types::NodeType::Managed
    } else {
        talos_types::NodeType::Personal
    };
    #[cfg(not(feature = "server"))]
    if node_type == talos_types::NodeType::Managed {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "This product does not include Server composition.",
        ));
    }
    let ProductStores {
        storage_connection,
        storage,
        profile_store,
        host_id,
        session_store_impl,
        node_store,
        project_store_impl,
        file_service,
        event_service,
    } = build_product_stores(&config, migration_dir, product).await?;
    file_service.reconcile_incomplete().await?;
    let session_store: Arc<dyn SessionStore> = session_store_impl.clone();
    let project_store: Arc<dyn ProjectStore> = project_store_impl.clone();
    let attachment_reader: Arc<dyn agent_protocol::AttachmentReader> = file_service.clone();
    let tool_image_store: Arc<dyn ToolImageStore> =
        Arc::new(super::tool_images::ToolImages(file_service.clone()));
    let personal = node_type == talos_types::NodeType::Personal;
    let worker = if personal || config.agent_node.embedded_worker {
        let resources = TalosWorkerResources {
            attachment_reader: file_service.clone(),
            tool_image_store: tool_image_store.clone(),
            agent_control: None,
            automation_control: None,
        };
        let host = if std::env::var_os("TALOS_DESKTOP_HOSTNAME").is_some() {
            talos_types::BrowserHostKind::Desktop
        } else {
            talos_types::BrowserHostKind::Server
        };
        Some(if personal {
            TalosWorker::build_personal(config.clone(), resources, host).await?
        } else {
            TalosWorker::build_with_browser_host(config.clone(), resources, host).await?
        })
    } else {
        None
    };
    let router: Arc<dyn Router> = Arc::new(RouterImpl::new());
    // A missing Provider must never redirect a default binding to a different Agent.
    let default_agent_id = talos_agent::AgentDefinitionLoader::load(&config.agent)?
        .into_iter()
        .min_by_key(|definition| !definition.enabled)
        .ok_or_else(|| {
            talos_error::TalosError::internal("Product routing has no Agent definition.")
        })?
        .id;
    router
        .add_binding(Binding {
            id: "default_binding".to_string(),
            agent_id: default_agent_id,
            rule: MatchRule::Default,
            priority: 1,
        })
        .await?;
    let coordinator = Arc::new(CoordinatorImpl::new(
        router,
        session_store.clone(),
        node_store.clone(),
    ));
    use talos_store::node::AgentNodeStore;
    let (worker_rpc, embedded) = if let Some(worker) = &worker {
        worker.set_delivery_scan_scope(session_ownership.scan_scope);
        let (rpc, local_auth) = worker.start_local(session_ownership.kind).await?;
        let environment = worker.local_environment(&rpc, local_auth.clone())?;
        let factory_host = rpc.clone();
        let factory_worker = worker.clone();
        let factory_auth = local_auth.clone();
        let factory_coordinator_id = host_id.clone();
        let harness_factory: talos_coordinator::WorkerHarnessFactory = Arc::new(move |agent_id| {
            factory_worker.local_harness(
                &factory_host,
                agent_id,
                &factory_auth,
                factory_coordinator_id.as_str(),
            )
        });
        coordinator
            .register_worker(
                "embedded".into(),
                harness_factory,
                environment,
                worker.deployments(),
            )
            .await?;
        let embedded = node_store
            .upsert_embedded(
                talos_types::NodeStatus::Enabled,
                chrono::Utc::now().timestamp(),
            )
            .await?;
        (Some(rpc), Some(embedded))
    } else {
        // Preserve an existing record while retiring its execution availability.
        if node_store.get("embedded").await?.is_some() {
            node_store
                .upsert_embedded(
                    talos_types::NodeStatus::Disabled,
                    chrono::Utc::now().timestamp(),
                )
                .await?;
        }
        (None, None)
    };
    let agent_catalog = Arc::new(talos_store::personal_agent::StorageAgentMetadataStore::new(
        storage.clone(),
    ));
    #[cfg(feature = "server")]
    let remote_publisher =
        super::agent_node_rpc::RemoteNodePublisher::new(coordinator.clone(), host_id.clone())?;
    #[cfg(feature = "server")]
    let node_service = (node_type == talos_types::NodeType::Managed).then(|| {
        talos_service::AgentNodeService::new(node_store.clone())
            .with_agent_catalog_store(agent_catalog.clone())
    });
    #[cfg(feature = "server")]
    let product_nodes = match &node_service {
        Some(server) => talos_service::ProductNodeAccess::from(server.clone()),
        None => talos_service::ProductNodeAccess::computer(
            embedded
                .expect("Computer composition owns its embedded Worker")
                .into_info(),
            Arc::new(agent_protocol::NodeAdmissionGates::default()),
        ),
    };
    #[cfg(not(feature = "server"))]
    let product_nodes = talos_service::ProductNodeAccess::computer(
        embedded
            .expect("Computer composition owns its embedded Worker")
            .into_info(),
        Arc::new(agent_protocol::NodeAdmissionGates::default()),
    );

    let cloud_auth = Arc::new(CloudAuthService::new(config.cloud.api_base_url.clone()));
    let auth_service: Arc<dyn AuthService> = cloud_auth.clone();
    let user_service: Arc<dyn UserService> = if config.gateway.auth {
        cloud_auth
    } else {
        Arc::new(OpenModeUserService)
    };

    let service = Arc::new(
        TalosService::new(
            coordinator.clone(),
            product_nodes,
            session_store.clone(),
            session_store_impl.clone(),
            project_store,
            profile_store.clone(),
            file_service,
            event_service.clone(),
            config.clone(),
            auth_service.clone(),
            user_service,
        )
        .with_node_type(node_type)
        .with_agent_management(agent_catalog),
    );
    let embedded_inventory_updates = worker.as_ref().map(|worker| worker.deployment_updates());
    if embedded_inventory_updates.is_some() {
        service.refresh_embedded_agent_inventory().await?;
    }
    service
        .account
        .set_cloud_session_cache(talos_auth::CloudSessionCache::for_talos_home(
            config.talos_paths().talos_home,
        ))?;
    service.set_coordinator_id(host_id.as_str().into());
    let session_loop_service = if let Some(rpc) = &worker_rpc {
        if let Some(worker) = &worker {
            service.set_embedded_session_delivery_port(Arc::new(EmbeddedWorkerDeliveryPort(
                worker.clone(),
            )));
        }
        service.set_session_owner(rpc.session_owner());
        service.set_session_scan_scope(session_ownership.scan_scope);
        if let Err(error) = service.reconcile_session_queue_owner().await {
            talos_logging::report_error(&error);
        }
        Some(Arc::downgrade(&service))
    } else if node_type == talos_types::NodeType::Managed {
        Some(Arc::downgrade(&service))
    } else {
        None
    };
    service.install_session_automation(
        session_store_impl.automation_store(),
        Arc::new(
            super::application_automation_control::ApplicationAutomationSkillResolver::new(
                Arc::downgrade(&coordinator),
                session_store.clone(),
            ),
        ),
    )?;
    let stores = Arc::new(super::application_host::ApplicationStores {
        #[cfg(test)]
        storage: storage.clone(),
        sessions: session_store_impl.clone(),
        nodes: node_store,
    });
    #[cfg(feature = "server")]
    let agent_control: Arc<dyn AgentControl> =
        Arc::new(ApplicationAgentControl::new(service.clone()));
    #[cfg(feature = "server")]
    let automation_control: Arc<dyn talos_tools::AutomationControl> = Arc::new(
        super::application_automation_control::ApplicationAutomationControl::new(service.clone()),
    );
    let local_data = super::agent_node_resources_rpc::NodeSessionDataRpc::local(
        session_store.clone(),
        attachment_reader.clone(),
    );
    if let Some(worker) = &worker {
        worker.use_local_resources({
            let service = Arc::downgrade(&service);
            let attachments = attachment_reader.clone();
            let images = tool_image_store.clone();
            move |session| {
                let data = local_data.clone();
                let service = service.clone();
                let (attachments, images) = (attachments.clone(), images.clone());
                Box::pin(async move {
                    let record = data.authorize_local_session(&session).await?;
                    let files = Arc::new(super::tool_images::InvocationFiles {
                        owner_user_id: record.user_id,
                        attachments,
                        images,
                    });
                    let service = service.upgrade().ok_or_else(|| {
                        talos_error::TalosError::new(
                            talos_error::ErrorCode::ServiceUnavailable,
                            "Local application is shutting down",
                        )
                    })?;
                    Ok(TalosWorkerResources {
                    attachment_reader: files.clone(),
                    tool_image_store: files,
                    agent_control: Some(Arc::new(ApplicationAgentControl::new(service.clone()))),
                    automation_control: Some(Arc::new(
                        super::application_automation_control::ApplicationAutomationControl::new(
                            service,
                        ),
                    )),
                })
                })
            }
        });
    }
    let resource_stop = tokio_util::sync::CancellationToken::new();
    let resource_stop_guard = std::sync::Arc::new(resource_stop.clone().drop_guard());
    let media = super::desktop_relay::DesktopRelay::new(resource_stop.clone());
    service.set_desktop_ingress(Arc::new(
        super::application_desktop::ApplicationDesktopIngress {
            local: media.clone(),
            remote: super::application_computer_identity::gateway_client(&config).await?,
            auth: auth_service.clone(),
        },
    ))?;
    if let Some(worker) = &worker {
        if worker.browser().snapshot()?.host == talos_types::BrowserHostKind::Docker {
            let registered = worker.registered_desktop_connector();
            worker
                .browser()
                .set_desktop_connector(Arc::new(move |request| {
                    let local = media.clone();
                    let registered = registered.clone();
                    Box::pin(async move {
                        // Route by the trusted reservation owner; an invalid local nonce
                        // must fail locally rather than retry through a different ingress.
                        if local.contains_reservation(&request.binding.stream_id).await {
                            local.attach_local_worker(request).await
                        } else {
                            registered(request).await
                        }
                    })
                }))?;
        }
    }

    let gateway: Arc<dyn Gateway> = Arc::new(ServiceGateway::new(service.clone()));
    let dream_memory_maintenance = crate::dream_memory_maintenance::DreamMemoryMaintenance::new(
        session_store_impl,
        service.clone(),
        coordinator.clone(),
        profile_store.clone(),
        config.automation.dream_memory_maintenance.clone(),
    );
    use talos_store::automation::native_jobs::NativeJobControlStore;
    let native_job_controls = Arc::new(
        talos_store::automation::native_jobs::DatabaseNativeJobControlStore::new(
            storage_connection.pool().clone(),
        ),
    );
    let initial_paused = native_job_controls.load_paused(host_id.as_str()).await?;
    let automation = application_automation::start_maintenance(
        profile_store,
        config.automation.profile_usage_retention.clone(),
        dream_memory_maintenance,
        config.automation.dream_memory_maintenance.clone(),
        talos_config::parse_timezone(&config.timezone)?,
        initial_paused,
        session_loop_service,
    )
    .await?;

    // No external MCP starts until every fallible assembly step has completed.
    if let Some(worker) = &worker {
        worker.activate_mcp()?;
    }
    let worker_failures = tokio::sync::watch::channel(None).0;
    // A shared home can contain another host's runner. Leave it untouched.
    let registration = if let (
        crate::ComputerRegistration::Enabled,
        Some(worker),
        Some(worker_rpc),
        Some(runner),
    ) = (
        registration_policy,
        &worker,
        &worker_rpc,
        &config.agent_node.runner,
    ) {
        let failures = worker_failures.clone();
        match talos_worker::RegisteredWorker::attach(
            worker,
            worker_rpc.clone(),
            runner,
            node_type,
            Some(Arc::new(move |error| {
                talos_logging::report_error(&error);
                failures.send_replace(Some(error.to_api_error()));
            })),
        )
        .await
        {
            Ok(registration) => Some(registration),
            Err(error) => {
                // Registration failure belongs to the cloud surface. The
                // already assembled local management runtime remains usable.
                talos_logging::report_error(&error);
                worker_failures.send_replace(Some(error.to_api_error()));
                None
            }
        }
    } else {
        None
    };
    let worker_registration = Arc::new(tokio::sync::Mutex::new(registration));
    let host = Arc::new_cyclic(|host| super::application_host::ApplicationHost {
        self_weak: host.clone(),
        registration_policy,
        computer_directory: Default::default(),
        registration_retirement: Default::default(),
        #[cfg(feature = "relay-client")]
        product_router: talos_gateway_http::HttpServer::new(
            service.clone(),
            event_service.clone(),
            auth_service.clone(),
            config.clone(),
            "127.0.0.1",
            0,
        )
        .with_routes(crate::product_capability_routes(
            talos_types::NodeType::Personal,
        ))
        .router(),
        #[cfg(feature = "relay-client")]
        product_relay: Default::default(),
        config: config.clone(),
        #[cfg(feature = "relay-client")]
        host_id: host_id.clone(),
        node_type,
        stores: stores.clone(),
        auth_service: auth_service.clone(),
        service: service.clone(),
        worker: worker.clone(),
        worker_rpc: worker_rpc.clone(),
        worker_registration: worker_registration.clone(),
        worker_failures: worker_failures.clone(),
        local_owner: Default::default(),
        tokens: Default::default(),
        lifecycle: Default::default(),
        background: Default::default(),
        agent_inventory: Default::default(),
    });
    if let Some(mut updates) = embedded_inventory_updates {
        let stop = resource_stop.clone();
        let service = service.clone();
        *host.agent_inventory.lock().await = Some(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = stop.cancelled() => break,
                    changed = updates.changed() => if changed.is_err() { break; },
                }
                if let Err(error) = service.refresh_embedded_agent_inventory().await {
                    talos_logging::report_error(&error);
                }
            }
        }));
    }
    if registration_policy == crate::ComputerRegistration::Enabled {
        host.install_peer_access();
        #[cfg(feature = "relay-client")]
        host.refresh_product_relay().await?;
    }
    let native_job_host: Arc<dyn talos_service::NativeJobHost> =
        Arc::new(super::application_native_jobs::ApplicationNativeJobHost {
            host: Arc::downgrade(&host),
            storage: storage.clone(),
            automation: automation.clone(),
            execution_instance_id: host_id.as_str().to_owned(),
        });
    service.install_native_job_control(Arc::new(
        talos_service::automation::native_jobs::NativeJobService::new(
            native_job_controls,
            Arc::downgrade(&native_job_host),
        ),
    ))?;
    let management: Arc<dyn talos_service::ManagementHost> = host.clone();
    service.set_management_host(Arc::downgrade(&management));
    if let Some(session) = service
        .account
        .read_auth_session(
            &talos_service::Actor::regular("anonymous"),
            Default::default(),
        )?
        .session
    {
        service.resume_account_host(
            &talos_service::Actor::regular(session.user.user_id)
                .with_role(session.user.role)
                .with_user_type(session.user.r#type)
                .with_access_token(session.access_token),
        );
    }
    #[cfg(feature = "server")]
    if node_type == talos_types::NodeType::Managed {
        let management = Arc::downgrade(&management);
        node_service
            .as_ref()
            .expect("Server authority assembled")
            .set_directory_observer(Arc::new(move |actor| {
                if let Some(host) = management.upgrade() {
                    host.resume(actor);
                }
            }));
    }
    Ok(TalosApplicationRuntime {
        #[cfg(feature = "server")]
        remote_publisher,
        host,
        host_id,
        worker,
        worker_rpc,
        resource_stop,
        _resource_stop_guard: resource_stop_guard,
        worker_registration,
        worker_failures,
        config,
        service,
        event_service,
        auth_service,
        gateway,
        coordinator,
        #[cfg(feature = "server")]
        node_service,
        #[cfg(feature = "server")]
        session_store,
        #[cfg(feature = "server")]
        attachment_reader,
        #[cfg(feature = "server")]
        agent_control,
        #[cfg(feature = "server")]
        automation_control,
        #[cfg(feature = "server")]
        tool_image_store,
        automation,
        _native_job_host: native_job_host,
    })
}

struct ProductStores {
    storage_connection: Arc<talos_storage::SqliteStorage>,
    storage: Arc<dyn talos_storage::Storage>,
    profile_store: Arc<dyn talos_store::profile::ProfileStore>,
    host_id: String,
    session_store_impl: Arc<DatabaseSessionStore>,
    node_store: Arc<DatabaseAgentNodeStore>,
    project_store_impl: Arc<StorageProjectStore>,
    file_service: Arc<FileService>,
    event_service: Arc<TimelineEventService>,
}

async fn build_product_stores(
    config: &Config,
    migration_dir: Option<&Path>,
    product: crate::LocalProduct,
) -> TalosResult<ProductStores> {
    let storage_connection = application_storage::connect_application_storage(config).await?;
    talos_fs::with_file_lock(
        &config.talos_paths().data_dir.join("product-startup"),
        || async {
            let assets;
            let migration_dir = match migration_dir {
                Some(path) => path,
                None => {
                    assets = talos_upgrade::prepare_runtime_resources(config)?;
                    &assets.database_migrations.backend_dir
                }
            };
            talos_upgrade::run_startup_upgrades(talos_upgrade::StartupUpgradeParams {
                product,
                config,
                storage: &storage_connection,
                database_migration_dir: migration_dir,
            })
            .await
        },
    )
    .await?;
    let (storage_impl, profile_store, file_store) =
        application_storage::build_database_stores(&storage_connection);
    let storage: Arc<dyn talos_storage::Storage> = storage_impl;
    let host_id = super::host_identity::open(storage.as_ref()).await?;
    let session_store_impl = Arc::new(DatabaseSessionStore::new(storage.clone()).await?);
    let node_store = Arc::new(DatabaseAgentNodeStore::new(&storage_connection));
    let project_store_impl = Arc::new(StorageProjectStore::new(storage.clone()).await?);
    let file_service = Arc::new(FileService::new(
        file_store,
        project_store_impl.clone(),
        application_storage::build_file_operators(&config.storage.files)?,
        config.storage.files.clone(),
        config.talos_paths().data_dir.join("uploads"),
    )?);
    let agent_execution_store: Arc<dyn AgentExecutionStore> = session_store_impl.clone();
    let event_service = Arc::new(TimelineEventService::new(agent_execution_store.clone()));
    Ok(ProductStores {
        storage_connection,
        storage,
        profile_store,
        host_id,
        session_store_impl,
        node_store,
        project_store_impl,
        file_service,
        event_service,
    })
}

/// Assemble product-definition management without execution, registration or background work.
pub(crate) async fn build_product_runtime(
    config: Config,
    migration_dir: Option<&Path>,
) -> TalosResult<super::TalosProductRuntime> {
    let stores = build_product_stores(&config, migration_dir, crate::LocalProduct::Tui).await?;
    use talos_store::node::AgentNodeStore;
    let embedded = stores
        .node_store
        .upsert_embedded(
            talos_types::NodeStatus::Enabled,
            chrono::Utc::now().timestamp(),
        )
        .await?;
    let product_nodes = talos_service::ProductNodeAccess::computer(
        embedded.into_info(),
        Arc::new(agent_protocol::NodeAdmissionGates::default()),
    );
    let coordinator = Arc::new(CoordinatorImpl::new(
        Arc::new(RouterImpl::new()),
        stores.session_store_impl.clone(),
        stores.node_store,
    ));
    let environment = Arc::new(talos_worker::manager::Manager::new(
        Arc::new(std::sync::RwLock::new(config.clone())),
        std::env::var_os("HOME").map(std::path::PathBuf::from),
    ));
    let unavailable_harness: talos_coordinator::WorkerHarnessFactory = Arc::new(|_| {
        Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "Product Worker execution is unavailable.",
        ))
    });
    coordinator
        .register_worker("embedded".into(), unavailable_harness, environment, vec![])
        .await?;
    let cloud = Arc::new(CloudAuthService::new(config.cloud.api_base_url.clone()));
    let auth_service: Arc<dyn AuthService> = cloud.clone();
    let users: Arc<dyn UserService> = if config.gateway.auth {
        cloud
    } else {
        Arc::new(OpenModeUserService)
    };
    let service = Arc::new(
        TalosService::new(
            coordinator.clone(),
            product_nodes,
            stores.session_store_impl.clone(),
            stores.session_store_impl.clone(),
            stores.project_store_impl,
            stores.profile_store,
            stores.file_service,
            stores.event_service.clone(),
            config.clone(),
            auth_service.clone(),
            users,
        )
        .with_node_type(talos_types::NodeType::Personal),
    );
    service
        .account
        .set_cloud_session_cache(talos_auth::CloudSessionCache::for_talos_home(
            config.talos_paths().talos_home,
        ))?;
    service.set_coordinator_id(stores.host_id);
    service.install_session_automation_definitions(
        stores.session_store_impl.automation_store(),
        Arc::new(
            super::application_automation_control::ApplicationAutomationSkillResolver::new(
                Arc::downgrade(&coordinator),
                stores.session_store_impl,
            ),
        ),
    )?;
    let gateway: Arc<dyn Gateway> = Arc::new(ServiceGateway::new(service.clone()));
    Ok(super::TalosProductRuntime {
        config,
        service,
        event_service: stores.event_service,
        auth_service,
        gateway,
    })
}

/// Direct in-process adapter connecting `TalosService` to its cohosted embedded `TalosWorker`.
struct EmbeddedWorkerDeliveryPort(TalosWorker);

impl talos_service::EmbeddedSessionDeliveryPort for EmbeddedWorkerDeliveryPort {
    fn claim_session_queue_owner<'a>(
        &'a self,
        owner_id: &'a str,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, TalosResult<u64>> {
        Box::pin(async move { self.0.claim_session_queue_owner(owner_id).await })
    }

    fn publish_session_queue_priority<'a>(
        &'a self,
        update: agent_protocol::SessionQueuePriorityUpdate,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async move { self.0.publish_session_queue_priority(update).await })
    }

    fn reconcile_session_queue_owner<'a>(
        &'a self,
        reconcile: agent_protocol::SessionQueueOwnerReconcile,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async move { self.0.reconcile_session_queue_owner(reconcile).await })
    }

    fn release_session_queue_owner<'a>(
        &'a self,
        owner_id: &'a str,
        owner_epoch: u64,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async move {
            self.0
                .release_session_queue_owner(owner_id, owner_epoch)
                .await
        })
    }

    fn has_pending_session_delivery<'a>(
        &'a self,
        session_id: &'a str,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, TalosResult<bool>> {
        Box::pin(async move { self.0.has_pending_session_delivery(session_id).await })
    }

    fn try_acquire_session_delivery_gate(
        &self,
        session_id: &str,
    ) -> Option<talos_service::EmbeddedSessionDeliveryGuard> {
        self.0.try_acquire_session_delivery_gate(session_id)
    }

    fn acquire_session_delivery_gate<'a>(
        &'a self,
        session_id: &'a str,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, talos_service::EmbeddedSessionDeliveryGuard>
    {
        Box::pin(async move { self.0.acquire_session_delivery_gate(session_id).await })
    }

    fn set_delivery_scan_scope(&self, scope: agent_protocol::SessionScanScope) {
        self.0.set_delivery_scan_scope(scope);
    }

    fn select_delivery_scan_session(&self, session_id: &str) {
        self.0.select_delivery_scan_session(session_id);
    }

    fn invalidate_delivery_policy<'a>(
        &'a self,
        session_id: &'a str,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async move { self.0.invalidate_delivery_policy(session_id).await })
    }

    fn publish_delivery_policy<'a>(
        &'a self,
        context: &'a agent_protocol::AgentContext,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, TalosResult<()>> {
        Box::pin(async move { self.0.publish_delivery_policy(context).await })
    }

    fn replay_client_delivery<'a>(
        &'a self,
        user_id: &'a str,
        request: talos_types::SessionSendRequest,
    ) -> talos_service::EmbeddedDeliveryFuture<
        'a,
        TalosResult<Option<talos_types::SessionSendResponse>>,
    > {
        Box::pin(async move { self.0.replay_client_delivery(user_id, request).await })
    }

    fn reserve_client_delivery<'a>(
        &'a self,
        user_id: &'a str,
        request: talos_types::SessionSendRequest,
        context: &'a agent_protocol::AgentContext,
    ) -> talos_service::EmbeddedDeliveryFuture<'a, TalosResult<talos_types::SessionSendResponse>>
    {
        Box::pin(async move {
            self.0
                .reserve_client_delivery(user_id, request, context)
                .await
        })
    }

    fn read_delivery_attribution<'a>(
        &'a self,
        delivery_id: &'a str,
        user_id: &'a str,
    ) -> talos_service::EmbeddedDeliveryFuture<
        'a,
        TalosResult<Option<talos_service::EmbeddedDeliveryAttribution>>,
    > {
        Box::pin(async move { self.0.read_delivery_attribution(delivery_id, user_id).await })
    }
}

#[cfg(test)]
#[path = "application_runtime_queue_tests.rs"]
mod queue_tests;

#[cfg(test)]
#[path = "application_session_send_tests.rs"]
mod session_send_tests;

#[cfg(test)]
#[path = "application_delivery_policy_tests.rs"]
mod delivery_policy_tests;

#[cfg(test)]
#[path = "application_session_tool_send_tests.rs"]
mod session_tool_send_tests;
