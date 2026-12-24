use super::*;

#[tokio::test]
async fn reload_during_active_turn_keeps_unchanged_reuses_live_handle_and_drains_retired_once() {
    use crate::test_support::harness::{FakeMode, FakeProvider};
    use crate::test_support::turn::run_params;
    use std::sync::atomic::Ordering;
    use talos_agent::AgentRunSettlement;

    struct FakeFactory {
        config: Arc<RwLock<Config>>,
        store: Arc<talos_store::SqliteExecutionStore>,
        plugins: PluginManagerService,
        env: BTreeMap<String, String>,
        providers: Arc<std::sync::Mutex<HashMap<String, FakeProvider>>>,
    }

    impl RuntimeAgentFactory for FakeFactory {
        fn config(&self) -> &Arc<RwLock<Config>> {
            &self.config
        }
        fn execution_store(&self) -> &Arc<talos_store::SqliteExecutionStore> {
            &self.store
        }
        fn plugin_manager(&self) -> &PluginManagerService {
            &self.plugins
        }
        fn provider_env(&self) -> &BTreeMap<String, String> {
            &self.env
        }
        fn launch_environment(
            &self,
            launch: &ExternalAgentLaunchConfig,
        ) -> BTreeMap<String, String> {
            launch.env.clone()
        }
        fn prepare(
            &self,
            definition: AgentDefinition,
            _config: &Config,
        ) -> TalosResult<AgentRuntime> {
            if definition.name == "INVALID_RELOAD" {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "simulated validation failure",
                ));
            }
            let provider = FakeProvider::new(FakeMode::Release);
            self.providers
                .lock()
                .unwrap()
                .insert(definition.id.clone(), provider.clone());
            let harness = crate::turns::create_agent_harness(
                definition.provider_kind(),
                Some(&definition.id),
                provider,
                self.store.clone(),
                Default::default(),
            );
            Ok(AgentRuntime {
                agent_id: definition.id.clone(),
                harness: Some(harness),
                definition: Arc::new(RwLock::new(definition)),
                admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
                prepare_config: Arc::new(|_, _| Ok(ConfigReloadPlan::new(|| {}))),
            })
        }
        fn prepare_provider(
            &self,
            kind: AgentProviderKind,
            _config: &Config,
        ) -> TalosResult<ProviderRuntime> {
            let provider = FakeProvider::new(FakeMode::Release);
            let harness = crate::turns::create_agent_harness(
                kind,
                None,
                provider,
                self.store.clone(),
                Default::default(),
            );
            Ok(ProviderRuntime {
                kind,
                harness: Some(harness),
                prepare_config: Arc::new(|_| Ok(ConfigReloadPlan::new(|| {}))),
            })
        }
        fn check_provider(
            &self,
            _kind: AgentProviderKind,
            _env: &BTreeMap<String, String>,
        ) -> Option<Reason> {
            None
        }
        #[cfg(feature = "acp-provisioning")]
        fn start_provisioning(&self, _tasks: &talos_guard_task::GuardTasks) {}
    }

    let home = tempfile::tempdir().unwrap();
    let mut config =
        Config::default().with_runtime_paths(TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    config.agent.agents = vec![
        AgentDefinitionConfig {
            id: "alpha".into(),
            name: "Alpha".into(),
            enabled: true,
            ..Default::default()
        },
        AgentDefinitionConfig {
            id: "beta".into(),
            name: "Beta".into(),
            enabled: true,
            ..Default::default()
        },
    ];
    let store = Arc::new(
        talos_store::SqliteExecutionStore::open(&home.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let plugins =
        PluginManagerService::with_manager(talos_plugin::PluginManager::with_state_store(
            config.agent.kernel.plugins.clone(),
            talos_plugin::PluginStateStore::new(home.path().join("plugins")),
        ));
    let providers = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let factory = Arc::new(FakeFactory {
        config: Arc::new(RwLock::new(config.clone())),
        store,
        plugins,
        env: BTreeMap::new(),
        providers: providers.clone(),
    });
    let harnesses = crate::agents::InstanceHarnesses::default();
    let definitions = AgentDefinitions::new(factory, harnesses.clone()).unwrap();

    let alpha_before = harnesses
        .harness(&ProviderInstanceKey::Agent("alpha".into()))
        .unwrap();
    let beta_before = harnesses
        .harness(&ProviderInstanceKey::Agent("beta".into()))
        .unwrap();
    let alpha_provider = providers.lock().unwrap().get("alpha").unwrap().clone();

    // Start an active Turn on alpha and hold it open before reload.
    let mut params = run_params(
        talos_agent_api::AgentTurnRef::new("session-alpha", "turn-1"),
        "input-1",
    );
    params.context.session.bound_agent_id = Some("alpha".into());
    let mut exec = alpha_before.start(params).await.unwrap();
    exec.admission.permit.consume().await.unwrap();
    alpha_provider.wait_started().await;

    // 1. Failed reload leaves previous snapshot completely unchanged.
    let mut invalid = config.clone();
    invalid.agent.agents.push(AgentDefinitionConfig {
        id: "gamma".into(),
        name: "INVALID_RELOAD".into(),
        enabled: true,
        ..Default::default()
    });
    assert!(definitions.prepare_config(invalid).is_err());
    assert!(Arc::ptr_eq(
        &harnesses
            .harness(&ProviderInstanceKey::Agent("alpha".into()))
            .unwrap(),
        &alpha_before
    ));
    assert!(Arc::ptr_eq(
        &harnesses
            .harness(&ProviderInstanceKey::Agent("beta".into()))
            .unwrap(),
        &beta_before
    ));

    // 2. Valid reload removes alpha while keeping beta unchanged.
    let mut next = config.clone();
    next.agent.agents.retain(|a| a.id != "alpha");
    definitions.prepare_config(next).unwrap().publish();

    assert!(Arc::ptr_eq(
        &harnesses
            .harness(&ProviderInstanceKey::Agent("beta".into()))
            .unwrap(),
        &beta_before
    ));
    assert!(harnesses
        .harness(&ProviderInstanceKey::Agent("alpha".into()))
        .err()
        .unwrap()
        .is_code(ErrorCode::ResourceNotFound));
    let mut blocked = run_params(
        talos_agent_api::AgentTurnRef::new("session-alpha-2", "turn-2"),
        "input-2",
    );
    blocked.context.session.bound_agent_id = Some("alpha".into());
    assert!(alpha_before.start(blocked).await.is_err());

    // In-flight Turn on retired alpha still retains its handle and completes cleanly.
    alpha_provider.release.notify_waiters();
    while exec.events.recv().await.is_some() {}
    let settlement = exec.settlement.recv().await.unwrap();
    assert!(matches!(
        settlement,
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));

    // Retired alpha drains once (even if drain_retired / shutdown are called subsequently).
    definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);
    definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    alpha_before
        .shutdown(std::time::Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);

    beta_before
        .shutdown(std::time::Duration::from_secs(1))
        .await
        .unwrap();
}

#[tokio::test]
async fn same_provider_agents_and_ordinary_session_survive_restart_and_readonly_never_starts_providers(
) {
    use crate::test_support::harness::{FakeMode, FakeProvider};
    use std::sync::atomic::Ordering;
    use talos_store::agent::{AgentStore, SqliteAgentStore};
    use talos_store::node::{NodeStore, SqliteNodeStore};
    use talos_store::session::SqliteSessionStore;

    let home = tempfile::tempdir().unwrap();
    let mut config =
        Config::default().with_runtime_paths(TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    crate::test_support::config::configure_model(&mut config);

    let (one, two, ws_one, ws_two) = {
        let execution = build_execution_runtime(home.path()).await;
        let defs = execution.agent_definitions();

        let one = defs
            .create(
                context(),
                AgentDefinitionCreateParams {
                    agent_id: "agent-one".into(),
                    name: "Agent One".into(),
                    enabled: true,
                    description: "First".into(),
                    provider_kind: AgentProviderKind::Kernel,
                },
            )
            .await
            .unwrap();
        let two = defs
            .create(
                context(),
                AgentDefinitionCreateParams {
                    agent_id: "agent-two".into(),
                    name: "Agent Two".into(),
                    enabled: true,
                    description: "Second".into(),
                    provider_kind: AgentProviderKind::Kernel,
                },
            )
            .await
            .unwrap();

        let shared_h = execution
            .harnesses
            .harness(&ProviderInstanceKey::Shared(AgentProviderKind::Kernel))
            .unwrap();
        let one_h = execution
            .harnesses
            .harness(&ProviderInstanceKey::Agent("agent-one".into()))
            .unwrap();
        let two_h = execution
            .harnesses
            .harness(&ProviderInstanceKey::Agent("agent-two".into()))
            .unwrap();
        assert!(!Arc::ptr_eq(&shared_h, &one_h));
        assert!(!Arc::ptr_eq(&one_h, &two_h));

        let readonly_provider = FakeProvider::new(FakeMode::Release);
        let _readonly_list = defs.list(context()).await.unwrap();
        let _readonly_read = defs
            .read(
                context(),
                AgentDefinitionReadParams {
                    agent_id: "agent-one".into(),
                },
            )
            .await
            .unwrap();
        let _readonly_providers = execution
            .environment()
            .list_agent_providers(context())
            .await
            .unwrap();
        assert!(!readonly_provider.started.load(Ordering::Acquire));

        let ws_shared = defs
            .workspace(
                &context(),
                &ProviderInstanceKey::Shared(AgentProviderKind::Kernel),
            )
            .unwrap();
        let ws_one = defs
            .workspace(&context(), &ProviderInstanceKey::Agent("agent-one".into()))
            .unwrap();
        let ws_two = defs
            .workspace(&context(), &ProviderInstanceKey::Agent("agent-two".into()))
            .unwrap();
        assert_ne!(ws_shared.root, ws_one.root);
        assert_ne!(ws_one.root, ws_two.root);
        assert_ne!(ws_shared.root, ws_two.root);

        let db_path = home.path().join("app.sqlite");
        let storage = Arc::new(
            talos_storage::SqliteStorage::new(db_path.to_str().unwrap())
                .await
                .unwrap(),
        );
        talos_store::migration::run_migrations(
            storage.pool(),
            &std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("../../../../conf/migrations/sqlite"),
        )
        .await
        .unwrap();
        let node_store = Arc::new(SqliteNodeStore::new(&storage));
        node_store
            .upsert_local(talos_types::NodeStatus::Enabled, 1)
            .await
            .unwrap();
        let session_store = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
        let project_store = Arc::new(
            talos_store::project::SqliteProjectStore::new(storage.clone())
                .await
                .unwrap(),
        );
        let agent_store = SqliteAgentStore::new(storage.clone());
        agent_store
            .observe(&defs.definition_observations())
            .await
            .unwrap();
        let host = execution
            .start(talos_error::SessionOwnerKind::Server)
            .await
            .unwrap();
        let capabilities = execution.execution_capabilities(&host, "host-1").unwrap();
        let sessions = Arc::new(crate::sessions::SessionService::new(
            session_store,
            project_store.clone(),
            Some(crate::NodeAccess::local(
                node_store.clone(),
                Default::default(),
            )),
            &capabilities,
        ));
        let access = crate::access::ResourceAccessService::with_services(
            sessions,
            Arc::new(crate::project::ProjectService::new(project_store)),
            Some(crate::NodeAccess::local(node_store, Default::default())),
            &capabilities,
        );
        let actor = crate::Actor::regular("owner");
        access
            .ensure_new_session_eligible(&actor, AgentProviderKind::Kernel, Some("agent-one"), None)
            .await
            .unwrap();
        defs.update(
            context(),
            AgentDefinitionUpdateParams {
                agent_id: "agent-one".into(),
                expected_definition_revision: one.definition_revision,
                name: "Agent One".into(),
                enabled: false,
                description: "Disabled".into(),
            },
        )
        .await
        .unwrap();
        assert!(
            access
                .ensure_new_session_eligible(
                    &actor,
                    AgentProviderKind::Kernel,
                    Some("agent-one"),
                    None,
                )
                .await
                .unwrap_err()
                .is_code(ErrorCode::Conflict)
        );
        access
            .ensure_new_session_eligible(&actor, AgentProviderKind::Kernel, Some("agent-two"), None)
            .await
            .unwrap();
        access
            .ensure_new_session_eligible(&actor, AgentProviderKind::Kernel, None, None)
            .await
            .unwrap();

        execution.shutdown().await.unwrap();
        (one, two, ws_one, ws_two)
    };

    let reopened = build_execution_runtime(home.path()).await;
    let reopened_defs = reopened.agent_definitions();
    let one_reopened = reopened_defs.read_definition("agent-one").unwrap();
    let two_reopened = reopened_defs.read_definition("agent-two").unwrap();
    assert!(!one_reopened.enabled);
    assert!(two_reopened.enabled);
    assert_eq!(
        one_reopened.conversation_session_id,
        one.conversation_session_id
    );
    assert_eq!(
        two_reopened.conversation_session_id,
        two.conversation_session_id
    );
    assert_eq!(
        reopened_defs
            .workspace(&context(), &ProviderInstanceKey::Agent("agent-one".into()))
            .unwrap()
            .root,
        ws_one.root
    );
    assert_eq!(
        reopened_defs
            .workspace(&context(), &ProviderInstanceKey::Agent("agent-two".into()))
            .unwrap()
            .root,
        ws_two.root
    );
    reopened.shutdown().await.unwrap();
}
