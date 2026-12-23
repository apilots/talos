use std::path::Path;
use std::sync::Arc;

use talos_auth::{AuthService, CloudAuthService, OpenModeUserService, UserService};
use talos_config::Config;
use talos_error::TalosResult;
use talos_gateway::{Gateway, ServiceGateway};
use talos_router::{Binding, MatchRule, Router, RouterImpl};
use talos_service::coordinator::Coordinator;
use talos_service::manager::files::FileService;
use talos_service::{TalosService, TimelineEventService};
use talos_store::node::SqliteNodeStore;
use talos_store::project::{ProjectStore, SqliteProjectStore};
use talos_store::session::{SessionStore, SqliteSessionStore};

use talos_service::runtime::{ExecutionRuntime, SessionResources};

use super::{application_automation, application_storage, TalosApplicationRuntime};

#[cfg(test)]
pub(crate) async fn build_application_runtime_with_migration_dir(
    config: Config,
    migration_dir: &Path,
) -> TalosResult<TalosApplicationRuntime> {
    build_application_runtime_with_policy(
        config,
        Some(migration_dir),
        crate::SessionOwnershipPolicy::default(),
        crate::LocalProduct::AppServer,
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
    let runtime_policy = if product == crate::LocalProduct::Server {
        talos_types::RuntimePolicy::SharedServer
    } else {
        talos_types::RuntimePolicy::PersonalDesktop
    };
    #[cfg(not(feature = "server"))]
    if runtime_policy == talos_types::RuntimePolicy::SharedServer {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ServiceUnavailable,
            "This product does not include Server composition.",
        ));
    }
    let ProductStores {
        storage_connection,
        storage,
        host_id,
        session_store_impl,
        node_store,
        project_store_impl,
        event_service,
    } = build_product_stores(&config, migration_dir, product).await?;
    // Only the execution runtime owns recovery of interrupted uploads.
    let file_service = Some(FileService::open(&config, &storage_connection)?);
    let session_store: Arc<dyn SessionStore> = session_store_impl.clone();
    let project_store: Arc<dyn ProjectStore> = project_store_impl.clone();
    let personal = runtime_policy == talos_types::RuntimePolicy::PersonalDesktop;
    let execution = if let Some(file_service) = &file_service {
        let resources = SessionResources {
            attachment_reader: file_service.clone(),
            tool_image_store: talos_service::manager::files::InvocationFiles::for_execution(
                file_service.clone(),
            ),
            session_owner: None,
        };
        let host = if std::env::var_os("TALOS_DESKTOP_HOSTNAME").is_some() {
            talos_types::BrowserHostKind::Desktop
        } else {
            talos_types::BrowserHostKind::Server
        };
        let runtime = if personal {
            ExecutionRuntime::build_personal(config.clone(), resources, host).await?
        } else {
            ExecutionRuntime::build_with_browser_host(config.clone(), resources, host).await?
        };
        file_service.reconcile_incomplete().await?;
        Some(runtime.with_files(file_service.clone())?)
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
    use talos_service::coordinator::{LocalAgentAvailability, LocalExecution};
    use talos_store::node::NodeStore;
    let (execution_host, local_execution, embedded) = if let Some(execution) = &execution {
        let host = execution.start(session_ownership.kind).await?;
        let environment = execution.local_environment(&host)?;
        let factory_host = host.clone();
        let factory_execution = execution.clone();
        let factory_coordinator_id = host_id.clone();
        let harness_factory: talos_service::coordinator::HarnessFactory =
            Arc::new(move |agent_id| {
                factory_execution.local_harness(
                    &factory_host,
                    agent_id,
                    factory_coordinator_id.as_str(),
                )
            });
        let local_execution = LocalExecution {
            harness_factory,
            environment: Some(environment),
            agent_inventory: execution
                .agent_inventory()
                .iter()
                .map(LocalAgentAvailability::from)
                .collect(),
        };
        let local_node = node_store
            .upsert_local(
                talos_types::NodeStatus::Enabled,
                chrono::Utc::now().timestamp(),
            )
            .await?;
        (Some(host), Some(local_execution), Some(local_node))
    } else {
        // Preserve an existing record while retiring its execution availability.
        if node_store
            .get(talos_types::LOCAL_COMPUTER_ID)
            .await?
            .is_some()
        {
            node_store
                .upsert_local(
                    talos_types::NodeStatus::Disabled,
                    chrono::Utc::now().timestamp(),
                )
                .await?;
        }
        (None, None, None)
    };
    let coordinator = Arc::new(match local_execution {
        Some(local_execution) => Coordinator::with_local_execution(
            router,
            session_store.clone(),
            node_store.clone(),
            local_execution,
        )?,
        None => Coordinator::new(router, session_store.clone(), node_store.clone()),
    });
    let agent_catalog = Arc::new(talos_store::agent::SqliteAgentStore::new(storage.clone()));
    let product_nodes = if runtime_policy == talos_types::RuntimePolicy::SharedServer {
        talos_service::NodeAccess::local(
            node_store.clone(),
            Arc::new(agent_protocol::KeyedLocks::default()),
        )
        .with_agent_catalog_store(agent_catalog.clone())
    } else {
        talos_service::NodeAccess::computer(
            embedded
                .expect("Computer composition owns its embedded execution runtime")
                .into_info(),
            Arc::new(agent_protocol::KeyedLocks::default()),
        )
    };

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
            project_store,
            event_service.clone(),
            config.clone(),
            auth_service.clone(),
            user_service,
        )
        .with_runtime_policy(runtime_policy)
        .with_agent_management(agent_catalog),
    );
    // Only definition-management hosts (Desktop / Server) reconcile SQLite `agents`
    // and clear pending name reservations; TUI/CLI only refresh in-memory Harness state.
    let manages_agent_definitions = product != crate::LocalProduct::Tui
        && !matches!(
            session_ownership.kind,
            talos_error::SessionOwnerKind::Tui
                | talos_error::SessionOwnerKind::Exec
                | talos_error::SessionOwnerKind::Cli
        );
    let embedded_inventory_updates = execution
        .as_ref()
        .map(|execution| execution.agent_inventory_updates());
    if embedded_inventory_updates.is_some() {
        if manages_agent_definitions {
            service.refresh_local_agent_inventory().await?;
        } else {
            service.refresh_local_harness_inventory().await?;
        }
    }
    service
        .account
        .set_cloud_session_cache(talos_auth::CloudSessionCache::for_talos_home(
            config.talos_paths().talos_home,
        ))?;
    service.set_coordinator_id(host_id.as_str().into());
    let loop_scan_enabled = if let Some(host) = &execution_host {
        service.set_session_owner(host.session_owner());
        host.set_automation_scan_scope(session_ownership.scan_scope);
        service.set_session_scan_scope(session_ownership.scan_scope);
        service.background_scan_enabled()
    } else {
        runtime_policy == talos_types::RuntimePolicy::SharedServer
    };
    service.install_session_automation(session_store_impl.automation_store())?;
    let stores = Arc::new(super::application_host::ApplicationStores {
        #[cfg(test)]
        storage: storage.clone(),
        sessions: session_store_impl.clone(),
        nodes: node_store.clone(),
    });
    if let (Some(execution), Some(files)) = (&execution, file_service.clone()) {
        execution.use_local_resources({
            let sessions = session_store.clone();
            move |session| {
                let sessions = sessions.clone();
                let files = files.clone();
                Box::pin(async move {
                    let record = super::agent_resource_authorization::authorize_local_session(
                        sessions.as_ref(),
                        &session,
                    )
                    .await?;
                    let files = talos_service::manager::files::InvocationFiles::for_session(
                        files,
                        record.user_id.clone(),
                    );
                    Ok(SessionResources {
                        attachment_reader: files.clone(),
                        tool_image_store: files,
                        session_owner: Some(record.user_id),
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
            auth: auth_service.clone(),
        },
    ))?;
    if let Some(execution) = &execution {
        if execution.browser().snapshot()?.host == talos_types::BrowserHostKind::Docker {
            execution
                .browser()
                .set_desktop_connector(Arc::new(move |request| {
                    let local = media.clone();
                    Box::pin(async move { local.attach_local_session(request).await })
                }))?;
        }
    }

    let gateway: Arc<dyn Gateway> = Arc::new(ServiceGateway::new(service.clone()));
    let dream_memory_maintenance = crate::dream_memory_maintenance::DreamMemoryMaintenance::new(
        session_store_impl,
        service.clone(),
        coordinator.clone(),
        config.automation.dream_memory_maintenance.clone(),
    );
    use talos_store::automation::native_jobs::NativeJobControlStore;
    let native_job_controls = Arc::new(crate::native_job_controls::YamlNativeJobControlStore::new(
        config.source_path(),
    ));
    let initial_paused = native_job_controls.load_paused(host_id.as_str()).await?;
    let automation = application_automation::start_maintenance(
        node_store,
        service.clone(),
        &config,
        dream_memory_maintenance,
        initial_paused,
        loop_scan_enabled,
    )
    .await?;

    // No external MCP starts until every fallible assembly step has completed.
    if let Some(execution) = &execution {
        execution.activate_mcp()?;
    }
    let registration_failures = tokio::sync::watch::channel(None).0;
    // A shared home can contain another host's runner. Leave it untouched.
    let registration =
        if let (crate::ComputerRegistration::Enabled, Some(execution), Some(runner)) =
            (registration_policy, &execution, &config.agent_node.runner)
        {
            match start_runner_session(&config, runner, execution.system_info().clone()) {
                Ok(session) => Some(session),
                Err(error) => {
                    // Registration failure belongs to the cloud surface. The
                    // already assembled local management runtime remains usable.
                    talos_logging::report_error(&error);
                    registration_failures.send_replace(Some(error.to_api_error()));
                    None
                }
            }
        } else {
            None
        };
    let connections_session = Arc::new(tokio::sync::Mutex::new(registration));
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
        .with_routes(crate::product_capability_routes(runtime_policy))
        .router(),
        #[cfg(feature = "relay-client")]
        product_relay: Default::default(),
        config: config.clone(),
        runtime_policy,
        stores: stores.clone(),
        auth_service: auth_service.clone(),
        service: service.clone(),
        execution: execution.clone(),
        connections_session: connections_session.clone(),
        registration_failures: registration_failures.clone(),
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
                let result = if manages_agent_definitions {
                    service.refresh_local_agent_inventory().await
                } else {
                    service.refresh_local_harness_inventory().await
                };
                if let Err(error) = result {
                    talos_logging::report_error(&error);
                }
            }
        }));
    }
    if registration_policy == crate::ComputerRegistration::Enabled {
        host.install_remote_management();
        #[cfg(feature = "relay-client")]
        host.refresh_product_relay().await?;
    }
    let native_job_host: Arc<dyn talos_service::NativeJobHost> =
        Arc::new(super::application_native_jobs::ApplicationNativeJobHost {
            host: Arc::downgrade(&host),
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
    Ok(TalosApplicationRuntime {
        host,
        host_id,
        execution,
        execution_host,
        resource_stop,
        _resource_stop_guard: resource_stop_guard,
        connections_session,
        registration_failures,
        config,
        service,
        event_service,
        auth_service,
        gateway,
        coordinator,
        #[cfg(test)]
        session_store,
        automation,
        _native_job_host: native_job_host,
    })
}

struct ProductStores {
    storage_connection: Arc<talos_storage::SqliteStorage>,
    storage: Arc<dyn talos_storage::Storage>,
    host_id: String,
    session_store_impl: Arc<SqliteSessionStore>,
    node_store: Arc<SqliteNodeStore>,
    project_store_impl: Arc<SqliteProjectStore>,
    event_service: Arc<TimelineEventService>,
}

async fn build_product_stores(
    config: &Config,
    migration_dir: Option<&Path>,
    product: crate::LocalProduct,
) -> TalosResult<ProductStores> {
    let paths = config.talos_paths();
    talos_upgrade::inspect_legacy_database_read_only(&paths).await?;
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
    let storage: Arc<dyn talos_storage::Storage> = storage_connection.clone();
    let host_id = super::host_identity::open(storage.as_ref()).await?;
    let session_store_impl = Arc::new(SqliteSessionStore::new(storage.clone()).await?);
    let node_store = Arc::new(SqliteNodeStore::new(&storage_connection));
    let project_store_impl = Arc::new(SqliteProjectStore::new(storage.clone()).await?);
    let event_service = Arc::new(TimelineEventService::new());
    Ok(ProductStores {
        storage_connection,
        storage,
        host_id,
        session_store_impl,
        node_store,
        project_store_impl,
        event_service,
    })
}

/// Assemble product-definition management without execution, registration or background work.
pub(crate) async fn build_product_runtime(
    config: Config,
    migration_dir: Option<&Path>,
    manage_execution: bool,
) -> TalosResult<super::TalosProductRuntime> {
    let stores = build_product_stores(&config, migration_dir, crate::LocalProduct::Tui).await?;
    use talos_store::node::NodeStore;
    let local_node = stores
        .node_store
        .upsert_local(
            talos_types::NodeStatus::Enabled,
            chrono::Utc::now().timestamp(),
        )
        .await?;
    let product_nodes = talos_service::NodeAccess::computer(
        local_node.into_info(),
        Arc::new(agent_protocol::KeyedLocks::default()),
    );
    let management = if manage_execution {
        talos_service::runtime::ExecutionManagement::open(&config, stores.host_id.clone()).await?
    } else {
        None
    };
    let owner = management.as_ref().map(|entry| entry.session_owner());
    let environment = management
        .as_ref()
        .map(|entry| entry.environment.clone())
        .unwrap_or_else(|| {
            Arc::new(talos_service::manager::Manager::new(
                Arc::new(std::sync::RwLock::new(config.clone())),
                std::env::var_os("HOME").map(std::path::PathBuf::from),
            ))
        });
    let factory: talos_service::coordinator::HarnessFactory = Arc::new(move |agent| {
        management
            .as_ref()
            .ok_or_else(|| {
                talos_error::TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "No existing execution journal.",
                )
            })?
            .harness(agent)
    });
    let coordinator = Arc::new(Coordinator::with_local_execution(
        Arc::new(RouterImpl::new()),
        stores.session_store_impl.clone(),
        stores.node_store,
        talos_service::coordinator::LocalExecution {
            harness_factory: factory,
            environment: Some(environment),
            agent_inventory: Vec::new(),
        },
    )?);
    let cloud = Arc::new(CloudAuthService::new(config.cloud.api_base_url.clone()));
    let auth_service: Arc<dyn AuthService> = cloud.clone();
    let users: Arc<dyn UserService> = if config.gateway.auth {
        cloud
    } else {
        Arc::new(OpenModeUserService)
    };
    let agent_catalog = Arc::new(talos_store::agent::SqliteAgentStore::new(stores.storage));
    let service = Arc::new(
        TalosService::new(
            coordinator.clone(),
            product_nodes,
            stores.session_store_impl.clone(),
            stores.project_store_impl,
            stores.event_service.clone(),
            config.clone(),
            auth_service.clone(),
            users,
        )
        .with_runtime_policy(talos_types::RuntimePolicy::PersonalDesktop)
        .with_agent_management(agent_catalog),
    );
    service
        .account
        .set_cloud_session_cache(talos_auth::CloudSessionCache::for_talos_home(
            config.talos_paths().talos_home,
        ))?;
    if let Some(owner) = owner {
        service.set_session_owner(owner);
    }
    service.set_coordinator_id(stores.host_id);
    service.install_session_automation(stores.session_store_impl.automation_store())?;
    let gateway: Arc<dyn Gateway> = Arc::new(ServiceGateway::new(service.clone()));
    Ok(super::TalosProductRuntime {
        config,
        service,
        event_service: stores.event_service,
        auth_service,
        gateway,
    })
}

fn start_runner_session(
    config: &Config,
    runner: &talos_config::AgentNodeRunnerConfig,
    system_info: talos_types::NodeSystemInfo,
) -> TalosResult<crate::connections_session::ConnectionsSession> {
    let client = super::application_computer_identity::runner_connections_client(config, runner)?;
    let credential = super::application_computer_identity::read_runner_credential(runner)?;
    Ok(crate::connections_session::ConnectionsSession::start(
        client,
        credential,
        Some(system_info),
    ))
}
