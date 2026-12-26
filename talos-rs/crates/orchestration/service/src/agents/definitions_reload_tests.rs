use super::*;
use crate::agents::ProviderBinder;
use crate::plugins::PluginManagerService;
use crate::test_support::harness::{FakeMode, FakeProvider};
use crate::test_support::turn::run_params;
use std::sync::atomic::{AtomicBool, Ordering};
use talos_config::ExternalAgentLaunchConfig;

#[derive(Clone)]
struct ControllableHarness {
    inner: Arc<dyn AgentHarness>,
    panic_on_drain: Arc<AtomicBool>,
}

macro_rules! fwd {
    ($($fn:ident($($arg:ident : $ty:ty),*) -> $ret:ty;)*) => {
        $(fn $fn(&self, $($arg: $ty),*) -> AgentFuture<'_, AgentResult<$ret>> { self.inner.$fn($($arg),*) })*
    };
}

impl AgentHarness for ControllableHarness {
    fn capabilities(&self) -> &AgentCapabilities {
        self.inner.capabilities()
    }
    fwd! {
        session_activity(s: AgentSessionContext, a: talos_types::SessionActivityAction) -> talos_types::SessionActivityResponse;
        model_catalog(w: talos_config::EffectiveWorkspace, r: bool) -> Option<talos_types::ModelListResponse>;
        fork_native_session(s: AgentSessionContext, t: AgentSessionContext, a: String) -> ();
        start(p: AgentRunParams) -> AgentRunExecution;
        submit_input(p: AgentInputParams) -> AgentAdmission;
        interrupt(p: AgentInterruptParams) -> talos_agent_api::AgentInterruptOutcome;
        compact_session(c: AgentContext) -> AgentRunExecution;
        clear_session(p: AgentSessionContext, e: talos_types::SessionHistoryCursor) -> ();
        close_session(s: AgentSessionContext, e: talos_types::SessionHistoryCursor) -> ();
        retire_session(s: AgentSessionContext, e: talos_types::SessionHistoryCursor) -> ();
        native_session_title(s: AgentSessionContext) -> Option<String>;
        form_session_memory(s: AgentSessionContext, o: MemoryUsageObserver, token: tokio_util::sync::CancellationToken) -> Option<u64>;
        stop_execution(t: std::time::Duration) -> ();
        shutdown(t: std::time::Duration) -> ();
    }
    fn drain(&self, timeout: std::time::Duration) -> AgentFuture<'_, AgentResult<()>> {
        if self.panic_on_drain.load(Ordering::Acquire) {
            panic!("simulated drain panic");
        }
        self.inner.drain(timeout)
    }
}

struct ReloadTestFixture {
    home: tempfile::TempDir,
    config: Config,
    definitions: AgentDefinitions,
    harnesses: crate::agents::InstanceHarnesses,
    providers: Arc<std::sync::Mutex<HashMap<String, FakeProvider>>>,
    panic_flags: Arc<std::sync::Mutex<HashMap<String, Arc<AtomicBool>>>>,
}

impl ReloadTestFixture {
    fn provider(&self, id: &str) -> FakeProvider {
        self.providers.lock().unwrap().get(id).unwrap().clone()
    }
    fn rev(&self, id: &str) -> u64 {
        self.definitions
            .read_definition(id)
            .unwrap()
            .definition_revision
    }
    async fn drain(&self, ms: u64) -> TalosResult<()> {
        self.definitions
            .drain_retired(std::time::Duration::from_millis(ms))
            .await
    }
    async fn delete_rev(&self, id: &str, rev: u64) -> TalosResult<()> {
        self.definitions
            .delete(
                context(),
                AgentDefinitionDeleteParams {
                    agent_id: id.into(),
                    expected_definition_revision: rev,
                },
            )
            .await
    }
    fn publish_agents(&self, keep: &[&str]) {
        let mut next = self.config.clone();
        next.agent.agents.retain(|a| keep.contains(&a.id.as_str()));
        self.definitions.prepare_config(next).unwrap().publish();
    }
}

async fn setup_reload_fixture(agent_ids: &[&str]) -> ReloadTestFixture {
    struct TestFactory {
        config: Arc<RwLock<Config>>,
        store: Arc<talos_store::SqliteExecutionStore>,
        plugins: PluginManagerService,
        providers: Arc<std::sync::Mutex<HashMap<String, FakeProvider>>>,
        panic_flags: Arc<std::sync::Mutex<HashMap<String, Arc<AtomicBool>>>>,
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
        fn prepare(
            &self,
            def: AgentDefinition,
            _: &Config,
            binder: &mut ProviderBinder,
        ) -> TalosResult<AgentRuntime> {
            if def.name == "INVALID_RELOAD" {
                return Err(TalosError::new(
                    ErrorCode::InvalidRequest,
                    "simulated validation failure",
                ));
            }
            let provider = FakeProvider::new(FakeMode::Release);
            self.providers
                .lock()
                .unwrap()
                .insert(def.id.clone(), provider.clone());
            let inner = crate::turns::create_agent_harness(
                def.provider_kind(),
                Some(&def.id),
                provider,
                self.store.clone(),
                binder.services().clone(),
            );
            let panic_flag = Arc::new(AtomicBool::new(false));
            self.panic_flags
                .lock()
                .unwrap()
                .insert(def.id.clone(), panic_flag.clone());
            binder.bind_harness(Arc::new(ControllableHarness {
                inner,
                panic_on_drain: panic_flag,
            }));
            Ok(AgentRuntime::new(
                def,
                Arc::new(|_, _| Ok(ConfigReloadPlan::new(|| {}))),
            ))
        }
        fn prepare_provider(
            &self,
            kind: AgentProviderKind,
            _: &Config,
            binder: &mut ProviderBinder,
        ) -> TalosResult<ProviderRuntime> {
            binder.bind(FakeProvider::new(FakeMode::Release));
            Ok(ProviderRuntime::new(
                kind,
                Arc::new(|_| Ok(ConfigReloadPlan::new(|| {}))),
            ))
        }
        fn check_provider(
            &self,
            _: AgentProviderKind,
            _: Option<&ExternalAgentLaunchConfig>,
        ) -> Option<Reason> {
            None
        }
    }

    let home = tempfile::tempdir().unwrap();
    let mut config = Config::default()
        .with_runtime_paths(TalosPaths::from_home(home.path().to_owned()))
        .with_workspace_definition(talos_config::WorkspaceDefinition::new(
            "workspace-1",
            home.path().join("workspaces"),
        ));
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
    let (providers, panic_flags) = (Default::default(), Default::default());
    let factory = Arc::new(TestFactory {
        config: Arc::new(RwLock::new(config.clone())),
        store,
        plugins,
        providers: Arc::clone(&providers),
        panic_flags: Arc::clone(&panic_flags),
    });
    let harnesses = crate::agents::InstanceHarnesses::default();
    let definitions = AgentDefinitions::new(factory, harnesses.clone()).unwrap();
    ReloadTestFixture {
        home,
        config,
        definitions,
        harnesses,
        providers,
        panic_flags,
    }
}

fn agent_run_params(sid: &str, tid: &str, input: &str, agent: &str) -> AgentRunParams {
    let mut cfg = Config::default();
    crate::test_support::config::configure_model(&mut cfg);
    let mut params = run_params(talos_agent_api::AgentTurnRef::new(sid, tid), input);
    params.context.session.bound_agent_id = Some(agent.into());
    params.context.model_selection =
        talos_types::resolve_default_model_selection(&cfg.llm).unwrap();
    params
}

fn make_fake_harness(
    execution: &TestDefinitionsRuntime,
    id: &str,
) -> (FakeProvider, Arc<dyn AgentHarness>) {
    let p = FakeProvider::new(FakeMode::Release);
    let h = crate::turns::create_agent_harness(
        AgentProviderKind::Kernel,
        Some(id),
        p.clone(),
        execution.store.clone(),
        Default::default(),
    );
    (p, h)
}

#[tokio::test]
async fn reload_during_active_turn_keeps_unchanged_reuses_live_handle_and_drains_retired_once() {
    use talos_agent::AgentRunSettlement;
    let f = setup_reload_fixture(&["alpha", "beta"]).await;
    let alpha_before = f
        .harnesses
        .harness(&ProviderInstanceKey::Agent("alpha".into()))
        .unwrap();
    let beta_before = f
        .harnesses
        .harness(&ProviderInstanceKey::Agent("beta".into()))
        .unwrap();
    let (alpha_provider, beta_provider) = (f.provider("alpha"), f.provider("beta"));

    let mut exec = alpha_before
        .start(agent_run_params(
            "session-alpha",
            "turn-1",
            "input-1",
            "alpha",
        ))
        .await
        .unwrap();
    exec.admission.permit.consume().await.unwrap();
    alpha_provider.wait_started().await;

    // 1. Failed reload leaves previous snapshot completely unchanged.
    let mut invalid = f.config.clone();
    invalid.agent.agents.push(AgentDefinitionConfig {
        id: "gamma".into(),
        name: "INVALID_RELOAD".into(),
        enabled: true,
        ..Default::default()
    });
    assert!(f.definitions.prepare_config(invalid).is_err());
    assert!(Arc::ptr_eq(
        &f.harnesses
            .harness(&ProviderInstanceKey::Agent("alpha".into()))
            .unwrap(),
        &alpha_before
    ));
    assert!(Arc::ptr_eq(
        &f.harnesses
            .harness(&ProviderInstanceKey::Agent("beta".into()))
            .unwrap(),
        &beta_before
    ));

    // 2. Valid reload removes alpha while keeping beta unchanged.
    f.publish_agents(&["beta"]);
    assert!(Arc::ptr_eq(
        &f.harnesses
            .harness(&ProviderInstanceKey::Agent("beta".into()))
            .unwrap(),
        &beta_before
    ));
    assert!(f
        .harnesses
        .harness(&ProviderInstanceKey::Agent("alpha".into()))
        .err()
        .unwrap()
        .is_code(ErrorCode::ResourceNotFound));

    // Immediate calls on the retired instance fail synchronously upon publish().
    let blocked = agent_run_params("session-alpha-2", "turn-2", "input-2", "alpha");
    assert!(alpha_before
        .start(blocked.clone())
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::ResourceNotFound));
    let workspace = talos_config::EffectiveWorkspace {
        workspace_id: "default".into(),
        user_id: "owner".into(),
        root: f.home.path().to_path_buf(),
    };
    assert!(alpha_before
        .model_catalog(workspace, false)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(alpha_before
        .session_activity(
            blocked.context.session,
            talos_types::SessionActivityAction::BackgroundWork
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));

    // Retiring again deduplicates by Arc::ptr_eq; active Turn completes cleanly; drains once.
    f.definitions
        .retire_for_test(Some("alpha".into()), alpha_before.clone());
    alpha_provider.release.notify_waiters();
    while exec.events.recv().await.is_some() {}
    assert!(matches!(
        exec.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    f.drain(5000).await.unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);
    f.drain(5000).await.unwrap();
    alpha_before
        .shutdown(std::time::Duration::from_secs(1))
        .await
        .unwrap();
    assert_eq!(alpha_provider.shutdown_count.load(Ordering::SeqCst), 1);

    f.publish_agents(&[]);
    f.drain(5000).await.unwrap();
    assert_eq!(beta_provider.shutdown_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn reload_releases_each_drained_harness_without_an_explicit_wait() {
    let f = setup_reload_fixture(&["alpha"]).await;
    let key = ProviderInstanceKey::Agent("alpha".into());
    for _ in 0..3 {
        let provider = f.provider("alpha");
        let retired = Arc::downgrade(&f.harnesses.harness(&key).unwrap());
        f.publish_agents(&[]);
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while retired.upgrade().is_some() {
                tokio::task::yield_now().await;
            }
        })
        .await
        .expect("successful reload must release its last Harness reference");
        assert_eq!(provider.shutdown_count.load(Ordering::SeqCst), 1);
        f.publish_agents(&["alpha"]);
    }
}

#[tokio::test]
async fn shutdown_deadline_includes_waiting_for_a_slow_delete() {
    let f = setup_reload_fixture(&["alpha"]).await;
    let provider = f.provider("alpha");
    provider.block_shutdown.store(true, Ordering::Release);
    let delete = f.delete_rev("alpha", f.rev("alpha"));
    tokio::pin!(delete);
    // Poll delete through publication and leave it waiting on the borrowed drain
    // handle. No other waiter can acquire the record lock until delete resumes.
    tokio::select! {
        biased;
        result = &mut delete => panic!("delete finished before provider release: {result:?}"),
        () = async {
            while f.definitions.runtime("alpha").is_some() {
                tokio::task::yield_now().await;
            }
        } => {}
    }
    let error = tokio::time::timeout(std::time::Duration::from_secs(2), f.drain(20))
        .await
        .expect("a shorter shutdown deadline must not inherit the delete timeout")
        .unwrap_err();
    assert!(error.is_code(ErrorCode::Timeout));
    assert_eq!(provider.shutdown_count.load(Ordering::SeqCst), 0);

    provider.block_shutdown.store(false, Ordering::Release);
    provider.shutdown_release.notify_one();
    delete.await.unwrap();
    f.drain(5000).await.unwrap();
    assert_eq!(provider.shutdown_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn failed_drain_retains_unresolved_instance_and_succeeds_on_retry() {
    let f = setup_reload_fixture(&["alpha", "beta"]).await;
    let (alpha, beta) = (f.provider("alpha"), f.provider("beta"));
    alpha.shutdown_fails.store(true, Ordering::Release);
    let key = ProviderInstanceKey::Agent("alpha".into());
    let retired = Arc::downgrade(&f.harnesses.harness(&key).unwrap());

    f.publish_agents(&["beta"]);
    assert!(f
        .drain(5000)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert_eq!(alpha.shutdown_count.load(Ordering::SeqCst), 1);
    f.publish_agents(&[]);
    assert!(f.drain(5000).await.is_err());
    assert_eq!(beta.shutdown_count.load(Ordering::SeqCst), 1);

    assert!(retired.upgrade().is_some());
    alpha.shutdown_fails.store(false, Ordering::Release);
    f.drain(5000).await.unwrap();
    assert!(retired.upgrade().is_none());
    assert_eq!(alpha.shutdown_count.load(Ordering::SeqCst), 3);
    f.drain(5000).await.unwrap();
    assert_eq!(alpha.shutdown_count.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn panic_inside_drain_task_is_not_dropped_by_second_retirement_or_host_shutdown() {
    let f = setup_reload_fixture(&["alpha", "beta"]).await;
    f.panic_flags
        .lock()
        .unwrap()
        .get("alpha")
        .unwrap()
        .store(true, Ordering::Release);
    f.publish_agents(&["beta"]);
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    f.publish_agents(&[]);

    let err = f.drain(5000).await.unwrap_err();
    assert!(
        err.is_code(ErrorCode::InternalError) && err.to_api_error().message.contains("panicked")
    );
    assert!(f.drain(5000).await.is_err());

    let execution = build_execution_runtime(f.home.path()).await;
    let (_, panic_inner) = make_fake_harness(&execution, "panicked-agent");
    execution.definitions.retire_for_test(
        Some("panicked-agent".into()),
        Arc::new(ControllableHarness {
            inner: panic_inner,
            panic_on_drain: Arc::new(AtomicBool::new(true)),
        }),
    );
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    let (ok_p, ok_h) = make_fake_harness(&execution, "ok-agent");
    execution
        .definitions
        .retire_for_test(Some("ok-agent".into()), ok_h);

    assert!(execution
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert_eq!(ok_p.shutdown_count.load(Ordering::SeqCst), 1);
    assert!(execution
        .definitions
        .drain_retired(std::time::Duration::from_secs(5))
        .await
        .is_err());
    let _ = execution.shutdown().await;
}

#[tokio::test]
async fn drain_retired_timeout_borrows_task_without_detaching_or_duplicating() {
    let f = setup_reload_fixture(&["alpha"]).await;
    let alpha = f.provider("alpha");
    alpha.block_shutdown.store(true, Ordering::Release);

    f.publish_agents(&[]);
    assert!(f.drain(50).await.unwrap_err().is_code(ErrorCode::Timeout));
    assert_eq!(alpha.shutdown_count.load(Ordering::SeqCst), 0);
    assert!(f.drain(20).await.unwrap_err().is_code(ErrorCode::Timeout));

    alpha.block_shutdown.store(false, Ordering::Release);
    alpha.shutdown_release.notify_waiters();
    f.drain(5000).await.unwrap();
    assert_eq!(alpha.shutdown_count.load(Ordering::SeqCst), 1);
    f.drain(5000).await.unwrap();
    assert_eq!(alpha.shutdown_count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn delete_closes_harness_once_propagates_errors_and_retries_cleanly() {
    let f = setup_reload_fixture(&["alpha", "beta", "gamma"]).await;
    let (alpha, beta, gamma) = (f.provider("alpha"), f.provider("beta"), f.provider("gamma"));

    f.delete_rev("alpha", f.rev("alpha")).await.unwrap();
    assert_eq!(alpha.shutdown_count.load(Ordering::SeqCst), 1);
    f.drain(5000).await.unwrap();
    assert_eq!(alpha.shutdown_count.load(Ordering::SeqCst), 1);

    // Delete failure propagates error and retries cleanly even when runtime is None.
    let beta_rev = f.rev("beta");
    beta.shutdown_fails.store(true, Ordering::Release);
    assert!(f
        .delete_rev("beta", beta_rev)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InternalError));
    assert!(f.definitions.runtime("beta").is_none());
    assert!(f.delete_rev("beta", beta_rev).await.is_err());
    beta.shutdown_fails.store(false, Ordering::Release);
    f.delete_rev("beta", beta_rev).await.unwrap();
    f.drain(5000).await.unwrap();

    gamma.shutdown_fails.store(true, Ordering::Release);
    assert!(f.delete_rev("gamma", f.rev("gamma")).await.is_err());
    assert!(f.drain(5000).await.is_err());
    gamma.shutdown_fails.store(false, Ordering::Release);
    f.drain(5000).await.unwrap();
}
