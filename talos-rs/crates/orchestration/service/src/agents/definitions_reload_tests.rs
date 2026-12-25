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
            let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let harness = crate::turns::create_agent_harness(
                definition.provider_kind(),
                Some(&definition.id),
                provider,
                self.store.clone(),
                talos_agent::AgentHarnessServices {
                    retired: Some(retired.clone()),
                    ..Default::default()
                },
            );
            Ok(AgentRuntime {
                agent_id: definition.id.clone(),
                harness: Some(harness),
                definition: Arc::new(RwLock::new(definition)),
                admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
                retired,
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

    // Immediate calls on the retired instance fail synchronously upon publish().
    let mut blocked = run_params(
        talos_agent_api::AgentTurnRef::new("session-alpha-2", "turn-2"),
        "input-2",
    );
    blocked.context.session.bound_agent_id = Some("alpha".into());
    assert!(alpha_before
        .start(blocked)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::ResourceNotFound));
    let workspace = talos_config::EffectiveWorkspace {
        workspace_id: "default".into(),
        user_id: "owner".into(),
        root: home.path().to_path_buf(),
    };
    assert!(alpha_before
        .model_catalog(workspace, false)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    let mut retired_session = run_params(
        talos_agent_api::AgentTurnRef::new("session-alpha", "turn-1"),
        "input-1",
    )
    .context
    .session;
    retired_session.bound_agent_id = Some("alpha".into());
    assert!(alpha_before
        .session_activity(
            retired_session,
            talos_types::SessionActivityAction::BackgroundWork
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));

    // Retiring the same instance again deduplicates by Arc::ptr_eq.
    definitions.retire_for_test(Some("alpha".into()), alpha_before.clone());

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

    // Second retirement removes beta and drains cleanly.
    let beta_provider = providers.lock().unwrap().get("beta").unwrap().clone();
    let mut empty = config.clone();
    empty.agent.agents.clear();
    definitions.prepare_config(empty).unwrap().publish();
    definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(beta_provider.shutdown_count.load(Ordering::SeqCst), 1);
}

#[derive(Clone)]
struct ControllableHarness {
    inner: Arc<dyn AgentHarness>,
    panic_on_drain: Arc<std::sync::atomic::AtomicBool>,
    fail_on_drain: Arc<std::sync::atomic::AtomicBool>,
}

impl AgentHarness for ControllableHarness {
    fn capabilities(&self) -> &AgentCapabilities {
        self.inner.capabilities()
    }
    fn session_activity(
        &self,
        session: AgentSessionContext,
        action: talos_types::SessionActivityAction,
    ) -> AgentFuture<'_, AgentResult<talos_types::SessionActivityResponse>> {
        self.inner.session_activity(session, action)
    }
    fn model_catalog(
        &self,
        workspace: talos_config::EffectiveWorkspace,
        refresh: bool,
    ) -> AgentFuture<'_, AgentResult<Option<talos_types::ModelListResponse>>> {
        self.inner.model_catalog(workspace, refresh)
    }
    fn fork_session_history(
        &self,
        params: AgentSessionForkParams,
    ) -> AgentFuture<'_, AgentResult<i64>> {
        self.inner.fork_session_history(params)
    }
    fn read_session_execution_state(
        &self,
        session: AgentSessionContext,
    ) -> AgentFuture<'_, AgentResult<Option<SessionExecutionState>>> {
        self.inner.read_session_execution_state(session)
    }
    fn replay_admitted_run(
        &self,
        params: AgentRunParams,
    ) -> AgentFuture<'_, AgentResult<Option<AgentRunExecution>>> {
        self.inner.replay_admitted_run(params)
    }
    fn start(&self, params: AgentRunParams) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        self.inner.start(params)
    }
    fn submit_input(
        &self,
        params: AgentInputParams,
    ) -> AgentFuture<'_, AgentResult<AgentAdmission>> {
        self.inner.submit_input(params)
    }
    fn interrupt(
        &self,
        params: AgentInterruptParams,
    ) -> AgentFuture<'_, AgentResult<talos_agent_api::AgentInterruptOutcome>> {
        self.inner.interrupt(params)
    }
    fn compact_session(
        &self,
        context: AgentContext,
    ) -> AgentFuture<'_, AgentResult<AgentRunExecution>> {
        self.inner.compact_session(context)
    }
    fn clear_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        self.inner.clear_session(params, expected)
    }
    fn retire_session(
        &self,
        session: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        self.inner.retire_session(session, expected)
    }
    fn close_session(
        &self,
        params: AgentSessionContext,
        expected: talos_types::SessionHistoryCursor,
    ) -> AgentFuture<'_, AgentResult<()>> {
        self.inner.close_session(params, expected)
    }
    fn generate_session_title(
        &self,
        params: AgentSessionTitleParams,
    ) -> AgentFuture<'_, AgentResult<Option<AgentSessionTitleResult>>> {
        self.inner.generate_session_title(params)
    }
    fn form_dream_memory(
        &self,
        params: DreamMemoryParams,
    ) -> AgentFuture<'_, AgentResult<DreamMemoryResult>> {
        self.inner.form_dream_memory(params)
    }
    fn stop_execution(&self, timeout: std::time::Duration) -> AgentFuture<'_, AgentResult<()>> {
        self.inner.stop_execution(timeout)
    }
    fn drain(&self, timeout: std::time::Duration) -> AgentFuture<'_, AgentResult<()>> {
        if self
            .panic_on_drain
            .load(std::sync::atomic::Ordering::Acquire)
        {
            panic!("simulated drain panic");
        }
        if self
            .fail_on_drain
            .load(std::sync::atomic::Ordering::Acquire)
        {
            return Box::pin(async { Err(TalosError::internal("simulated drain failure")) });
        }
        self.inner.drain(timeout)
    }
    fn shutdown(&self, timeout: std::time::Duration) -> AgentFuture<'_, AgentResult<()>> {
        self.inner.shutdown(timeout)
    }
}

struct ReloadTestFixture {
    home: tempfile::TempDir,
    config: Config,
    definitions: AgentDefinitions,
    providers: Arc<std::sync::Mutex<HashMap<String, crate::test_support::harness::FakeProvider>>>,
    panic_flags: Arc<std::sync::Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>>,
}

async fn setup_reload_fixture(agent_ids: &[&str]) -> ReloadTestFixture {
    use crate::test_support::harness::{FakeMode, FakeProvider};

    struct TestFactory {
        config: Arc<RwLock<Config>>,
        store: Arc<talos_store::SqliteExecutionStore>,
        plugins: PluginManagerService,
        env: BTreeMap<String, String>,
        providers: Arc<std::sync::Mutex<HashMap<String, FakeProvider>>>,
        panic_flags: Arc<std::sync::Mutex<HashMap<String, Arc<std::sync::atomic::AtomicBool>>>>,
    }

    impl RuntimeAgentFactory for TestFactory {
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
            let provider = FakeProvider::new(FakeMode::Release);
            self.providers
                .lock()
                .unwrap()
                .insert(definition.id.clone(), provider.clone());
            let retired = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let inner = crate::turns::create_agent_harness(
                definition.provider_kind(),
                Some(&definition.id),
                provider,
                self.store.clone(),
                talos_agent::AgentHarnessServices {
                    retired: Some(retired.clone()),
                    ..Default::default()
                },
            );
            let panic_flag = Arc::new(std::sync::atomic::AtomicBool::new(false));
            self.panic_flags
                .lock()
                .unwrap()
                .insert(definition.id.clone(), panic_flag.clone());
            let harness: Arc<dyn AgentHarness> = Arc::new(ControllableHarness {
                inner,
                panic_on_drain: panic_flag,
                fail_on_drain: Arc::new(std::sync::atomic::AtomicBool::new(false)),
            });
            Ok(AgentRuntime {
                agent_id: definition.id.clone(),
                harness: Some(harness),
                definition: Arc::new(RwLock::new(definition)),
                admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
                retired,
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
    crate::test_support::config::configure_model(&mut config);
    config.agent.agents = agent_ids
        .iter()
        .map(|id| AgentDefinitionConfig {
            id: (*id).into(),
            name: format!("Agent {id}"),
            enabled: true,
            ..Default::default()
        })
        .collect();
    std::fs::create_dir_all(config.source_path().parent().unwrap()).unwrap();
    let mut value = serde_json::to_value(&config).unwrap();
    value["logging"].as_object_mut().unwrap().remove("file");
    value["storage"]
        .as_object_mut()
        .unwrap()
        .remove("connection_string");
    std::fs::write(config.source_path(), serde_json::to_vec(&value).unwrap()).unwrap();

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
    let panic_flags = Arc::new(std::sync::Mutex::new(HashMap::new()));
    let factory = Arc::new(TestFactory {
        config: Arc::new(RwLock::new(config.clone())),
        store: store.clone(),
        plugins,
        env: BTreeMap::new(),
        providers: providers.clone(),
        panic_flags: panic_flags.clone(),
    });
    let harnesses = crate::agents::InstanceHarnesses::default();
    let definitions = AgentDefinitions::new(factory, harnesses.clone()).unwrap();
    ReloadTestFixture {
        home,
        config,
        definitions,
        providers,
        panic_flags,
    }
}

#[tokio::test]
async fn failed_drain_retains_unresolved_instance_and_succeeds_on_retry() {
    use std::sync::atomic::Ordering;

    let fixture = setup_reload_fixture(&["alpha", "beta"]).await;
    let alpha_provider = fixture
        .providers
        .lock()
        .unwrap()
        .get("alpha")
        .unwrap()
        .clone();
    let beta_provider = fixture
        .providers
        .lock()
        .unwrap()
        .get("beta")
        .unwrap()
        .clone();
    alpha_provider.shutdown_fails.store(true, Ordering::Release);

    let mut next = fixture.config.clone();
    next.agent.agents.retain(|a| a.id != "alpha");
    fixture
        .definitions
        .prepare_config(next.clone())
        .unwrap()
        .publish();

    let err = fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);

    // Second retirement drains beta without dropping unresolved alpha.
    next.agent.agents.retain(|a| a.id != "beta");
    fixture.definitions.prepare_config(next).unwrap().publish();
    assert!(fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .is_err());
    assert_eq!(beta_provider.shutdown_count.load(Ordering::SeqCst), 1);

    // Clearing the fault lets the retry succeed cleanly once.
    alpha_provider
        .shutdown_fails
        .store(false, Ordering::Release);
    fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 3);

    // Subsequent drain does not close alpha again.
    fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn panic_inside_drain_task_is_not_dropped_by_second_retirement_or_host_shutdown() {
    use std::sync::atomic::Ordering;

    let fixture = setup_reload_fixture(&["alpha", "beta"]).await;
    fixture
        .panic_flags
        .lock()
        .unwrap()
        .get("alpha")
        .unwrap()
        .store(true, Ordering::Release);

    let mut next = fixture.config.clone();
    next.agent.agents.retain(|a| a.id != "alpha");
    fixture
        .definitions
        .prepare_config(next.clone())
        .unwrap()
        .publish();

    // Yield until the background drain task finishes panicking BEFORE retiring beta.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // A second retirement must NOT drop the finished panicked JoinHandle.
    next.agent.agents.retain(|a| a.id != "beta");
    fixture.definitions.prepare_config(next).unwrap().publish();

    let err = fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
    assert!(err.to_api_error().message.contains("panicked"), "{err:?}");

    // Retrying drain_retired continues to report Err while panicked state is unresolved.
    assert!(fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .is_err());

    // Host ExecutionRuntime::shutdown_harnesses also reports Err on a panicked retired task.
    let execution = build_execution_runtime(fixture.home.path()).await;
    let fake_provider = crate::test_support::harness::FakeProvider::new(
        crate::test_support::harness::FakeMode::Release,
    );
    let inner = crate::turns::create_agent_harness(
        AgentProviderKind::Kernel,
        Some("panicked-agent"),
        fake_provider,
        execution.execution_store(),
        Default::default(),
    );
    let panic_harness: Arc<dyn AgentHarness> = Arc::new(ControllableHarness {
        inner,
        panic_on_drain: Arc::new(std::sync::atomic::AtomicBool::new(true)),
        fail_on_drain: Arc::new(std::sync::atomic::AtomicBool::new(false)),
    });
    execution.retire_harness_for_test(Some("panicked-agent".into()), panic_harness);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    // Retire a second harness; panicked-agent must remain unresolved.
    let ok_provider = crate::test_support::harness::FakeProvider::new(
        crate::test_support::harness::FakeMode::Release,
    );
    let ok_harness = crate::turns::create_agent_harness(
        AgentProviderKind::Kernel,
        Some("ok-agent"),
        ok_provider.clone(),
        execution.execution_store(),
        Default::default(),
    );
    execution.retire_harness_for_test(Some("ok-agent".into()), ok_harness);

    let err = execution
        .shutdown_harnesses(std::time::Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
    assert_eq!(ok_provider.shutdown_count.load(Ordering::SeqCst), 1);
    assert!(execution
        .shutdown_harnesses(std::time::Duration::from_secs(5))
        .await
        .is_err());
    execution.shutdown_background_tasks().await.unwrap();
}

#[tokio::test]
async fn drain_retired_timeout_borrows_task_without_detaching_or_duplicating() {
    use std::sync::atomic::Ordering;

    let fixture = setup_reload_fixture(&["alpha"]).await;
    let alpha_provider = fixture
        .providers
        .lock()
        .unwrap()
        .get("alpha")
        .unwrap()
        .clone();
    alpha_provider.block_shutdown.store(true, Ordering::Release);

    let mut next = fixture.config.clone();
    next.agent.agents.clear();
    fixture.definitions.prepare_config(next).unwrap().publish();

    let err = fixture
        .definitions
        .drain_retired(std::time::Duration::from_millis(50))
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Timeout));
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 0);

    // A second short timeout still borrows the same task without duplicating shutdown.
    let err = fixture
        .definitions
        .drain_retired(std::time::Duration::from_millis(20))
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Timeout));

    // Releasing the slow drain lets retry complete with shutdown_count == 1.
    alpha_provider
        .block_shutdown
        .store(false, Ordering::Release);
    alpha_provider.shutdown_release.notify_waiters();
    fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);
    fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn delete_closes_harness_once_propagates_errors_and_retries_cleanly() {
    use std::sync::atomic::Ordering;

    let fixture = setup_reload_fixture(&["alpha", "beta", "gamma"]).await;
    let alpha_provider = fixture
        .providers
        .lock()
        .unwrap()
        .get("alpha")
        .unwrap()
        .clone();
    let beta_provider = fixture
        .providers
        .lock()
        .unwrap()
        .get("beta")
        .unwrap()
        .clone();
    let gamma_provider = fixture
        .providers
        .lock()
        .unwrap()
        .get("gamma")
        .unwrap()
        .clone();

    // 1. Clean delete closes harness exactly once (no duplicate race).
    let alpha_rev = fixture
        .definitions
        .read_definition("alpha")
        .unwrap()
        .definition_revision;
    fixture
        .definitions
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: "alpha".into(),
                expected_definition_revision: alpha_rev,
            },
        )
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);
    fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);

    // 2. Delete failure propagates error and retries cleanly even when runtime is already None.
    beta_provider.shutdown_fails.store(true, Ordering::Release);
    let beta_rev = fixture
        .definitions
        .read_definition("beta")
        .unwrap()
        .definition_revision;
    let err = fixture
        .definitions
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: "beta".into(),
                expected_definition_revision: beta_rev,
            },
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
    assert!(fixture.definitions.runtime("beta").is_none());

    // Retrying delete while fault persists still returns Err (never falsely Ok(())).
    assert!(fixture
        .definitions
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: "beta".into(),
                expected_definition_revision: beta_rev,
            },
        )
        .await
        .is_err());

    // Clearing the fault allows delete retry to succeed cleanly.
    beta_provider.shutdown_fails.store(false, Ordering::Release);
    fixture
        .definitions
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: "beta".into(),
                expected_definition_revision: beta_rev,
            },
        )
        .await
        .unwrap();
    fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();

    // 3. Failed delete also stays visible to host drain_retired until fault clears.
    gamma_provider.shutdown_fails.store(true, Ordering::Release);
    let gamma_rev = fixture
        .definitions
        .read_definition("gamma")
        .unwrap()
        .definition_revision;
    assert!(fixture
        .definitions
        .delete(
            context(),
            AgentDefinitionDeleteParams {
                agent_id: "gamma".into(),
                expected_definition_revision: gamma_rev,
            },
        )
        .await
        .is_err());
    assert!(fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .is_err());
    gamma_provider
        .shutdown_fails
        .store(false, Ordering::Release);
    fixture
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn execution_runtime_stop_execution_and_shutdown_harnesses_handle_retired_instances() {
    use crate::test_support::harness::{FakeMode, FakeProvider};
    use crate::test_support::turn::run_params;
    use std::sync::atomic::Ordering;

    let home = tempfile::tempdir().unwrap();
    let execution = build_execution_runtime(home.path()).await;

    // 1. Active Turn on a retired harness is escalated/stopped by ExecutionRuntime::stop_execution.
    let slow_provider = FakeProvider::new(FakeMode::Release);
    let slow_harness = crate::turns::create_agent_harness(
        AgentProviderKind::Kernel,
        Some("retired-slow"),
        slow_provider.clone(),
        execution.execution_store(),
        Default::default(),
    );
    let mut params = run_params(
        talos_agent_api::AgentTurnRef::new("session-retired-slow", "turn-1"),
        "hello",
    );
    params.context.session.bound_agent_id = Some("retired-slow".into());
    let exec = slow_harness.start(params).await.unwrap();
    exec.admission.permit.consume().await.unwrap();
    slow_provider.wait_started().await;

    execution.retire_harness_for_test(Some("retired-slow".into()), slow_harness);
    execution
        .stop_execution(std::time::Duration::from_secs(5))
        .await
        .unwrap();
    assert!(execution
        .execution_store()
        .interrupted_executions()
        .await
        .unwrap()
        .is_empty());

    // 2. shutdown_harnesses still closes all live harnesses even when a retired harness fails.
    let failing_provider = FakeProvider::new(FakeMode::Release);
    failing_provider
        .shutdown_fails
        .store(true, Ordering::Release);
    let failing_harness = crate::turns::create_agent_harness(
        AgentProviderKind::Kernel,
        Some("retired-fail"),
        failing_provider.clone(),
        execution.execution_store(),
        Default::default(),
    );
    execution.retire_harness_for_test(Some("retired-fail".into()), failing_harness);

    let live_provider = FakeProvider::new(FakeMode::Release);
    let live_harness = crate::turns::create_agent_harness(
        AgentProviderKind::Kernel,
        Some("live-fake"),
        live_provider.clone(),
        execution.execution_store(),
        Default::default(),
    );
    let mut agent_cfg = execution.config().read().unwrap().agent.clone();
    agent_cfg.agents = vec![AgentDefinitionConfig {
        id: "live-fake".into(),
        name: "Live Fake".into(),
        enabled: true,
        ..Default::default()
    }];
    let live_definition = AgentDefinitionLoader::load(&agent_cfg)
        .unwrap()
        .into_iter()
        .next()
        .unwrap();
    execution.agents.insert_runtime_for_test(AgentRuntime {
        agent_id: "live-fake".into(),
        harness: Some(live_harness.clone()),
        definition: Arc::new(RwLock::new(live_definition)),
        admission_gate: Arc::new(tokio::sync::RwLock::new(true)),
        retired: Arc::new(std::sync::atomic::AtomicBool::new(false)),
        prepare_config: Arc::new(|_, _| Ok(ConfigReloadPlan::new(|| {}))),
    });

    let err = execution
        .shutdown_harnesses(std::time::Duration::from_secs(5))
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InternalError));
    assert_eq!(slow_provider.shutdown_count.load(Ordering::SeqCst), 1);
    assert_eq!(live_provider.shutdown_count.load(Ordering::SeqCst), 1);
    // Every other live harness in the runtime was also shut down despite the retired failure.
    let mut blocked_live = run_params(
        talos_agent_api::AgentTurnRef::new("session-live-after-shutdown", "turn-1"),
        "hello",
    );
    blocked_live.context.session.bound_agent_id = Some("live-fake".into());
    assert!(live_harness
        .start(blocked_live)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::InternalError));

    // Clear retired fault and finish clean shutdown.
    failing_provider
        .shutdown_fails
        .store(false, Ordering::Release);
    execution.shutdown().await.unwrap();
    assert_eq!(live_provider.shutdown_count.load(Ordering::SeqCst), 1);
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
