pub use talos_harness::test_support::turn::*;

#[cfg(test)]
pub(crate) fn session_owner(home: &std::path::Path) -> talos_run_control::SessionOwner {
    talos_run_control::SessionOwner::new(
        home.join("session-locks"),
        talos_error::SessionOwnerKind::Server,
    )
}

#[cfg(test)]
pub(crate) fn noop_binder() -> crate::turns::LocalResourceBinder {
    std::sync::Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }))
}

#[cfg(test)]
pub(crate) struct TestAgentFactory {
    pub(crate) config: std::sync::Arc<std::sync::RwLock<talos_config::Config>>,
    pub(crate) store: std::sync::Arc<talos_store::SqliteExecutionStore>,
    pub(crate) plugins: crate::plugins::PluginManagerService,
    pub(crate) provider: FakeProvider,
}

#[cfg(test)]
impl crate::agents::RuntimeAgentFactory for TestAgentFactory {
    fn config(&self) -> &std::sync::Arc<std::sync::RwLock<talos_config::Config>> {
        &self.config
    }
    fn execution_store(&self) -> &std::sync::Arc<talos_store::SqliteExecutionStore> {
        &self.store
    }
    fn plugin_manager(&self) -> &crate::plugins::PluginManagerService {
        &self.plugins
    }
    fn prepare(
        &self,
        definition: talos_agent::AgentDefinition,
        _config: &talos_config::Config,
        binder: &mut crate::agents::ProviderBinder,
    ) -> talos_error::TalosResult<crate::agents::AgentRuntime> {
        binder.bind(self.provider.clone());
        Ok(crate::agents::AgentRuntime::new(
            definition,
            std::sync::Arc::new(|_, _| Ok(crate::config::ConfigReloadPlan::new(|| {}))),
        ))
    }
    fn prepare_provider(
        &self,
        kind: talos_types::AgentProviderKind,
        _config: &talos_config::Config,
        binder: &mut crate::agents::ProviderBinder,
    ) -> talos_error::TalosResult<crate::agents::ProviderRuntime> {
        binder.bind(self.provider.clone());
        Ok(crate::agents::ProviderRuntime::new(
            kind,
            std::sync::Arc::new(|_| Ok(crate::config::ConfigReloadPlan::new(|| {}))),
        ))
    }
    fn check_provider(
        &self,
        _kind: talos_types::AgentProviderKind,
        _launch: Option<&talos_config::ExternalAgentLaunchConfig>,
    ) -> Option<talos_types::AgentProviderUnavailableReason> {
        None
    }
}

#[cfg(test)]
pub(crate) struct TestDefinitionsRuntime {
    pub(crate) config: std::sync::Arc<std::sync::RwLock<talos_config::Config>>,
    pub(crate) store: std::sync::Arc<talos_store::SqliteExecutionStore>,
    pub(crate) definitions: crate::agents::AgentDefinitions,
    pub(crate) harnesses: crate::agents::InstanceHarnesses,
    pub(crate) manager: std::sync::Arc<crate::computer::Manager>,
    session_owner: talos_run_control::SessionOwner,
    session_gate: crate::turns::SessionGate,
    lifetime: std::sync::Arc<tokio_util::sync::DropGuard>,
    pub(crate) attachment: crate::turns::ExecutionAttachment,
    pub(crate) worktrees: std::sync::Arc<crate::workspace::WorktreeService>,
}

#[cfg(test)]
impl TestDefinitionsRuntime {
    pub(crate) async fn open(home: &std::path::Path, config: talos_config::Config) -> Self {
        Self::with_provider(home, config, FakeMode::Immediate).await
    }
    pub(crate) async fn with_provider(
        home: &std::path::Path,
        config: talos_config::Config,
        mode: FakeMode,
    ) -> Self {
        let paths = config.talos_paths();
        if let Some(parent) = paths.sqlite_db.parent() {
            std::fs::create_dir_all(parent).unwrap();
        }
        let storage = std::sync::Arc::new(
            talos_storage::SqliteStorage::new_with_max_connections(
                paths.sqlite_db.to_str().expect("UTF-8 SQLite path"),
                1,
            )
            .await
            .unwrap(),
        );
        crate::test_support::run_test_migrations(storage.pool()).await;
        let store = std::sync::Arc::new(talos_store::test_fixtures::store_from_pool(
            &paths.sqlite_db,
            storage.pool().clone(),
        ));
        let plugins = crate::plugins::PluginManagerService::with_manager(
            talos_plugin::PluginManager::with_state_store(
                config.agent.kernel.plugins.clone(),
                talos_plugin::PluginStateStore::new(home.join("plugins")),
            ),
        );
        let config_lock = std::sync::Arc::new(std::sync::RwLock::new(config.clone()));
        let factory = std::sync::Arc::new(TestAgentFactory {
            config: config_lock.clone(),
            store: store.clone(),
            plugins: plugins.clone(),
            provider: FakeProvider::new(mode),
        });
        let harnesses = crate::agents::InstanceHarnesses::default();
        let definitions = crate::agents::AgentDefinitions::open(factory, harnesses.clone())
            .await
            .unwrap();
        let worktrees = std::sync::Arc::new(crate::workspace::WorktreeService::new(
            store.clone(),
            config.talos_paths().talos_home.clone(),
        ));
        let session_owner = session_owner(home);
        let attachment = crate::turns::ExecutionAttachment::default();
        let lifetime = attachment.attach_host().unwrap();
        let config_store = std::sync::Arc::new(talos_config::YamlConfigStore::with_env_path(
            config.source_path(),
            config.talos_paths().env_file,
        ));
        let defs_hook = definitions.clone();
        let cfg_hook = config_lock.clone();
        let config_service = crate::config::ConfigService::new(
            config_store,
            plugins.execution_gate(),
            std::sync::Arc::new(move |_| {
                let next = cfg_hook.read().unwrap().reload()?;
                let plan = defs_hook.prepare_config(next.clone())?;
                let cfg_hook = cfg_hook.clone();
                Ok(crate::config::ConfigReloadPlan::new(move || {
                    *cfg_hook.write().unwrap() = next;
                    plan.publish();
                }))
            }),
        );
        let manager = std::sync::Arc::new(
            crate::computer::Manager::new(config_lock.clone(), Some(home.to_path_buf()))
                .with_session_owner(Some(session_owner.clone()))
                .with_agent_definitions(definitions.clone())
                .with_worktrees(worktrees.clone())
                .with_plugin_manager(plugins)
                .with_config_service(config_service),
        );
        Self {
            config: config_lock,
            store,
            definitions,
            harnesses,
            manager,
            session_owner,
            session_gate: crate::turns::SessionGate::new(home.join("execution-admission")),
            lifetime,
            attachment,
            worktrees,
        }
    }

    pub(crate) fn with_files(mut self, files: std::sync::Arc<crate::file::FileService>) -> Self {
        files.set_history(self.store.clone());
        self.manager = std::sync::Arc::new(
            crate::computer::Manager::new(self.config.clone(), None)
                .with_files(Some(files))
                .with_session_owner(Some(self.session_owner.clone()))
                .with_agent_definitions(self.definitions.clone())
                .with_worktrees(self.worktrees.clone()),
        );
        self
    }

    pub(crate) fn agent_definitions(&self) -> crate::agents::AgentDefinitions {
        self.definitions.clone()
    }

    pub(crate) fn execution_store(&self) -> std::sync::Arc<talos_store::SqliteExecutionStore> {
        self.store.clone()
    }

    pub(crate) fn harnesses(
        &self,
    ) -> Vec<(
        talos_agent::ProviderInstanceKey,
        std::sync::Arc<dyn agent_protocol::AgentHarness>,
    )> {
        self.definitions.harnesses()
    }

    pub(crate) fn manager(&self) -> std::sync::Arc<crate::computer::Manager> {
        self.manager.clone()
    }

    pub(crate) fn environment(&self) -> std::sync::Arc<dyn agent_protocol::NodeEnvironment> {
        crate::computer::LocalEnvironment::build(
            self.manager.clone(),
            self.session_gate.clone(),
            Some(self.store.clone()),
            self.session_owner.clone(),
            self.attachment.stop_token(),
            false,
        )
    }

    pub(crate) fn capabilities(&self, peer_id: &str) -> crate::ExecutionCapabilities {
        crate::ExecutionCapabilities::live(
            crate::turns::JournalCapabilities {
                execution_store: self.store.clone(),
                config: self.config.clone(),
                worktrees: self.worktrees.clone(),
                session_gate: self.session_gate.clone(),
                session_owner: self.session_owner.clone(),
                environment: self.environment(),
                peer_id: peer_id.to_owned(),
            },
            self.harnesses.clone(),
            noop_binder(),
            std::sync::Arc::new(talos_llm_provider::ReloadableLlmProviderRouter::new(
                std::sync::Arc::new(|_| {
                    Err(talos_error::TalosError::internal("unused test llm router"))
                }),
            )),
            self.lifetime.clone(),
            self.attachment.clone(),
        )
    }

    pub(crate) async fn service(
        &self,
    ) -> (
        crate::TalosService,
        std::sync::Arc<talos_store::session::SqliteSessionStore>,
        std::sync::Arc<talos_storage::SqliteStorage>,
    ) {
        use crate::test_support::service_fixture::*;
        use talos_store::node::NodeStore;

        let storage = Arc::new(SqliteStorage::from_pool(
            talos_store::test_fixtures::pool(&self.store).clone(),
        ));
        let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
        let nodes = Arc::new(talos_store::node::SqliteNodeStore::new(&storage));
        nodes
            .upsert_local(talos_types::NodeStatus::Enabled, 1)
            .await
            .unwrap();
        let auth = Arc::new(TestAuthService);
        let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
        let config = self.config.read().unwrap().clone();
        let service = TalosService::with_execution_capabilities(
            crate::NodeAccess::local(nodes, Default::default()),
            sessions.clone(),
            projects,
            Arc::new(TimelineEventService::new(sessions.clone())),
            config,
            auth.clone(),
            auth,
            self.capabilities(&uuid::Uuid::new_v4().to_string()),
        )
        .unwrap()
        .with_agent_runtime(self.agent_definitions())
        .with_agent_management(Arc::new(talos_store::agent::SqliteAgentStore::new(
            storage.clone(),
        )));

        (service, sessions, storage)
    }

    pub(crate) async fn shutdown(&self) -> talos_error::TalosResult<()> {
        self.attachment.shutdown().await?;
        let _ = self
            .definitions
            .drain_retired(std::time::Duration::from_secs(5))
            .await;
        for (_, h) in self.definitions.harnesses() {
            let _ = h.shutdown(std::time::Duration::from_secs(5)).await;
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) fn agent_request(id: &str) -> talos_types::AgentCreateRequest {
    use talos_types::{
        AgentAvatar, AgentAvatarColor, AgentAvatarShape, AgentProviderKind, AgentRef,
    };
    let avatar = AgentAvatar::Preset {
        shape: AgentAvatarShape::Orbit,
        color: AgentAvatarColor::Blue,
        material: None,
    };
    talos_types::AgentCreateRequest {
        agent_ref: AgentRef {
            node_id: talos_types::LOCAL_COMPUTER_ID.into(),
            agent_id: id.into(),
        },
        name: id.into(),
        enabled: true,
        description: String::new(),
        provider_kind: AgentProviderKind::Kernel,
        avatar,
        model_selection: None,
        team_id: None,
    }
}

#[cfg(test)]
pub(crate) async fn application_with_personal_conversation(
    home: &std::path::Path,
) -> (
    TestDefinitionsRuntime,
    crate::TalosService,
    std::sync::Arc<talos_store::session::SqliteSessionStore>,
    std::sync::Arc<talos_storage::SqliteStorage>,
    String,
) {
    use crate::test_support::service_fixture::*;
    let mut config = configured_test_config()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.into()));
    config.apply_derived_paths();
    let runtime = TestDefinitionsRuntime::open(home, config).await;
    let (service, store, storage) = runtime.service().await;
    let actor = Actor::regular("member-user").with_access_token("member-user");
    let info = service
        .create_agent(&actor, agent_request("agent-a"))
        .await
        .unwrap();
    (
        runtime,
        service,
        store,
        storage,
        info.definition.conversation_session_id.unwrap(),
    )
}
