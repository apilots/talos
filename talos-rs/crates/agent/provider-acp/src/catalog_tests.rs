use super::*;

#[tokio::test]
async fn native_options_retain_last_success_and_obey_reloaded_ttl() {
    let entry = Observation::default();
    let scope = [1; 32];
    let ttl = Duration::from_secs(talos_config::AcpConfig::default().model_catalog_ttl_secs);
    assert_eq!(ttl, Duration::from_secs(86400));
    let read = |value| async move { Ok(value) };
    assert_eq!(entry.read(scope, ttl, false, read(1)).await.unwrap(), 1);
    assert_eq!(entry.read(scope, ttl, false, read(2)).await.unwrap(), 1);
    assert_eq!(entry.read(scope, ttl, true, read(3)).await.unwrap(), 3);
    let failed = async { Err(TalosError::internal("fixture failed")) };
    assert!(entry.read(scope, ttl, true, failed).await.is_err());
    assert_eq!(entry.read(scope, ttl, false, read(4)).await.unwrap(), 3);
    let short = Duration::from_millis(25);
    assert_eq!(entry.read(scope, short, false, read(6)).await.unwrap(), 6);
    tokio::time::timeout(Duration::from_secs(2), async {
        while entry.values.contains_key(&scope) {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    assert_eq!(entry.read(scope, short, false, read(7)).await.unwrap(), 7);
    assert_eq!(
        entry
            .read(scope, Duration::ZERO, false, read(5))
            .await
            .unwrap(),
        5
    );
}

#[tokio::test]
async fn overlapping_refreshes_share_a_fill_even_without_reuse() {
    let entry = Observation::default();
    let scope = [1; 32];
    let (first, second) = tokio::join!(
        biased;
        entry.read(scope, Duration::ZERO, true, async {
            tokio::task::yield_now().await;
            Ok(1)
        }),
        entry.read(scope, Duration::ZERO, true, async { panic!("duplicate probe") })
    );
    assert_eq!((first.unwrap(), second.unwrap()), (1, 1));
}

struct ProbeFixture {
    dir: tempfile::TempDir,
    gate: std::path::PathBuf,
    log: std::path::PathBuf,
    provider: AcpProvider,
    _run: talos_run_control::ActiveRunControl,
    control: talos_agent::AgentOperationControl,
}

impl ProbeFixture {
    async fn start(provider_id: &str, extra_args: &[&str]) -> Self {
        use std::collections::BTreeMap;
        use std::path::PathBuf;
        use talos_agent::AgentProvider;

        let dir = tempfile::tempdir().unwrap();
        let gate = dir.path().join("release.gate");
        let log = dir.path().join(format!("{provider_id}.jsonl"));
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agy.py");
        let mut args = vec![
            script.display().to_string(),
            log.display().to_string(),
            "--close".into(),
            "--exit-gate".into(),
            gate.display().to_string(),
        ];
        args.extend(extra_args.iter().map(|arg| (*arg).to_owned()));
        let invalid = || TalosError::new(talos_error::ErrorCode::InvalidRequest, "unused");
        let provider = AcpProvider::with_compatibility_negotiation(
            crate::AcpProviderParams {
                host: None,
                session_artifacts: false,
                provider_id: provider_id.into(),
                command: PathBuf::from("python3"),
                args,
                env: BTreeMap::new(),
                state_root: dir.path().join("state"),
                binding_store: Arc::new(crate::InMemoryAcpBindingStore::new()),
                attachment_reader: Arc::new(move |_| Err(invalid())),
                save_file: Arc::new(move |_, _, _| Box::pin(async move { Err(invalid()) })),
                file_limits: Default::default(),
                memory_reader: Arc::new(crate::tests::DummyMemory),
            },
            crate::PermissionMapping::FixedFullAccess,
        )
        .unwrap()
        .discover_on_new()
        .with_idle_limits(talos_config::AcpConfig {
            model_catalog_ttl_secs: 0,
            account_status_ttl_secs: 0,
            ..Default::default()
        });
        let run =
            talos_run_control::ActiveRunControl::new(talos_run_control::RunControlScope::Turn(
                talos_agent_api::AgentTurnRef::new(provider_id, "run-1"),
            ));
        let control = talos_agent::AgentOperationControl::from_run_control(&run);
        provider.start(control.clone()).await.unwrap();
        Self {
            dir,
            gate,
            log,
            provider,
            _run: run,
            control,
        }
    }

    fn workspace(&self, id: &str) -> Workspace {
        let root = self.dir.path().join(format!("ws-{id}"));
        std::fs::create_dir_all(&root).unwrap();
        Workspace {
            workspace_id: id.into(),
            user_id: "user-1".into(),
            root,
        }
    }

    fn draining(&self) -> std::path::PathBuf {
        self.log.with_extension("draining")
    }

    fn exited(&self) -> std::path::PathBuf {
        self.log.with_extension("exited")
    }

    fn release_gate(&self) {
        std::fs::write(&self.gate, "go").unwrap();
    }

    fn reset_gate(&self) {
        let _ = std::fs::remove_file(&self.gate);
    }

    fn available_permits(&self) -> usize {
        self.provider.inner.probe_drains.available_permits()
    }

    async fn wait_draining(&self, expected: usize) {
        wait_for_lines(&self.draining(), expected).await;
    }

    async fn wait_exited(&self, expected: usize) {
        wait_for_lines(&self.exited(), expected).await;
    }

    async fn wait_permits(&self, expected: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.available_permits() != expected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("timed out waiting for probe drain permits");
    }

    async fn shutdown(self) {
        use talos_agent::AgentProvider;
        self.provider.shutdown(self.control).await.unwrap();
    }
}

fn line_count(path: &std::path::Path) -> usize {
    std::fs::read_to_string(path)
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

async fn wait_for_lines(path: &std::path::Path, expected: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while line_count(path) < expected {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("timed out waiting for fixture marker lines");
}

#[tokio::test]
async fn ephemeral_probes_drain_in_background_and_exit_cleanly() {
    use talos_agent::AgentProvider;

    let fixture = ProbeFixture::start("probe-bg-drain", &[]).await;
    let ws = fixture.workspace("main");

    // Gate and release each detached probe path independently so slow startup
    // never races earlier probes against the SDK's EOF exit deadline.
    for step in 1..=3 {
        fixture.reset_gate();
        match step {
            1 => {
                let catalog = fixture
                    .provider
                    .model_catalog(&ws, AgentProviderKind::Antigravity, None, None, None, false)
                    .await
                    .unwrap()
                    .unwrap();
                assert!(!catalog.models.is_empty());
            }
            2 => {
                let detached = fixture
                    .provider
                    .model_catalog(
                        &ws,
                        AgentProviderKind::Antigravity,
                        None,
                        Some("detached-session"),
                        None,
                        false,
                    )
                    .await
                    .unwrap()
                    .unwrap();
                assert!(!detached.models.is_empty());
            }
            3 => {
                let accounts = fixture
                    .provider
                    .provider_accounts(&ws, AgentProviderKind::Antigravity, false)
                    .await
                    .unwrap();
                assert!(!accounts.accounts.is_empty());
            }
            _ => unreachable!(),
        }

        fixture.wait_draining(step).await;
        assert_eq!(line_count(&fixture.exited()), step - 1);
        assert_eq!(
            fixture.available_permits(),
            crate::MAX_BACKGROUND_PROBE_DRAINS - 1
        );

        fixture.release_gate();
        fixture.wait_exited(step).await;
        fixture
            .wait_permits(crate::MAX_BACKGROUND_PROBE_DRAINS)
            .await;
    }

    fixture.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn provider_shutdown_waits_for_and_terminates_stuck_draining_probes() {
    use talos_agent::AgentProvider;

    let fixture = ProbeFixture::start("probe-shutdown", &[]).await;
    let ws = fixture.workspace("main");
    let catalog = fixture
        .provider
        .model_catalog(&ws, AgentProviderKind::Antigravity, None, None, None, false)
        .await
        .unwrap()
        .unwrap();
    assert!(!catalog.models.is_empty());
    fixture.wait_draining(1).await;
    assert_eq!(
        fixture.available_permits(),
        crate::MAX_BACKGROUND_PROBE_DRAINS - 1
    );

    let exited = fixture.exited();
    let provider = fixture.provider.clone();
    fixture.shutdown().await;
    assert_eq!(
        provider.inner.probe_drains.available_permits(),
        crate::MAX_BACKGROUND_PROBE_DRAINS
    );
    assert_eq!(line_count(&exited), 0);
}

#[tokio::test]
async fn rapid_probes_bound_background_drains_with_inline_fallback() {
    use talos_agent::AgentProvider;

    let fixture = ProbeFixture::start("probe-bounded", &[]).await;
    let ws = fixture.workspace("overflow");

    // Deterministically saturate all background drain slots.
    let held = fixture
        .provider
        .inner
        .probe_drains
        .clone()
        .acquire_many_owned(crate::MAX_BACKGROUND_PROBE_DRAINS as u32)
        .await
        .unwrap();
    assert_eq!(fixture.available_permits(), 0);

    // Poll the overflow probe until the fixture hits EOF (.draining) and verify
    // it remains pending (inline shutdown) until the exit gate is released.
    {
        let overflow = fixture.provider.model_catalog(
            &ws,
            AgentProviderKind::Antigravity,
            None,
            None,
            None,
            false,
        );
        tokio::pin!(overflow);
        tokio::select! {
            result = &mut overflow => {
                panic!("overflow probe must wait inline when saturated: {result:?}");
            }
            _ = fixture.wait_draining(1) => {}
        }
        assert_eq!(line_count(&fixture.exited()), 0);

        fixture.release_gate();
        let catalog = overflow.await.unwrap().unwrap();
        assert!(!catalog.models.is_empty());
    }
    fixture.wait_exited(1).await;
    drop(held);
    assert_eq!(
        fixture.available_permits(),
        crate::MAX_BACKGROUND_PROBE_DRAINS
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn probe_error_semantics_preserved_with_slow_and_failing_exit() {
    use talos_agent::AgentProvider;

    // Case A: read error returns without awaiting slow adapter exit.
    let read_err = ProbeFixture::start("probe-err-read", &["--fail-session-new"]).await;
    let ws_a = read_err.workspace("err-a");
    let err = read_err
        .provider
        .model_catalog(
            &ws_a,
            AgentProviderKind::Antigravity,
            None,
            None,
            None,
            false,
        )
        .await
        .unwrap_err();
    assert!(err.to_string().contains("probe read failed"));
    read_err.wait_draining(1).await;
    assert_eq!(line_count(&read_err.exited()), 0);
    read_err.release_gate();
    read_err.wait_exited(1).await;
    read_err
        .wait_permits(crate::MAX_BACKGROUND_PROBE_DRAINS)
        .await;
    read_err.shutdown().await;

    // Case B: completed read stays Ok when background adapter exit fails.
    let exit_err = ProbeFixture::start("probe-err-exit", &["--exit-error"]).await;
    let ws_b = exit_err.workspace("err-b");
    let catalog = exit_err
        .provider
        .model_catalog(
            &ws_b,
            AgentProviderKind::Antigravity,
            None,
            None,
            None,
            false,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(!catalog.models.is_empty());
    exit_err.wait_draining(1).await;
    exit_err.release_gate();
    exit_err.wait_exited(1).await;
    exit_err
        .wait_permits(crate::MAX_BACKGROUND_PROBE_DRAINS)
        .await;
    exit_err.shutdown().await;
}

#[tokio::test]
async fn attached_session_catalog_never_drains_or_closes_live_connection() {
    use talos_agent::{AgentProvider, AgentSession};

    let fixture = ProbeFixture::start("probe-attached", &[]).await;
    let ws = fixture.workspace("attached");
    let ctx = talos_agent::AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        workspace: ws.clone(),
        provider_kind: AgentProviderKind::Antigravity,
        bound_agent_id: None,
        session_id: "attached-session".into(),
        definition: None,
    };
    let session = fixture
        .provider
        .session(ctx, fixture.control.clone())
        .await
        .unwrap();
    session
        .activity(talos_types::SessionActivityAction::AccountStatus)
        .await
        .unwrap();
    assert!(session.existing_handle().await.is_some());

    let catalog = fixture
        .provider
        .model_catalog(
            &ws,
            AgentProviderKind::Antigravity,
            None,
            Some("attached-session"),
            Some(&session),
            false,
        )
        .await
        .unwrap()
        .unwrap();
    assert!(!catalog.models.is_empty());
    assert!(session.existing_handle().await.is_some());
    assert_eq!(line_count(&fixture.draining()), 0);
    assert_eq!(
        fixture.available_permits(),
        crate::MAX_BACKGROUND_PROBE_DRAINS
    );

    fixture.shutdown().await;
}

#[derive(Default)]
struct GatedInspector {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    fail: std::sync::atomic::AtomicBool,
}

impl crate::AcpProviderInspector for GatedInspector {
    fn discover_model_thoughts<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> crate::InspectFuture<
        'a,
        AgentResult<std::collections::BTreeMap<String, crate::ObservedThought>>,
    > {
        Box::pin(async move {
            if ctx.refresh {
                self.entered.notify_one();
                self.release.notified().await;
                if self.fail.load(std::sync::atomic::Ordering::Relaxed) {
                    return Err(TalosError::internal("fixture catalog refresh failed"));
                }
            }
            Ok(Default::default())
        })
    }
}

async fn stale_fixture(
    id: &str,
) -> (
    ProbeFixture,
    Workspace,
    ModelListResponse,
    Arc<GatedInspector>,
) {
    let mut fixture = ProbeFixture::start(id, &[]).await;
    fixture.release_gate();
    let ws = fixture.workspace("main");
    let inspector = Arc::new(GatedInspector::default());
    fixture.provider = fixture.provider.with_inspector(inspector.clone());
    let mut stale = fixture.provider.provider_catalog(&ws, false).await.unwrap();
    stale.refreshed_at = Some(1);
    let provider = &fixture.provider;
    snapshot::save(
        &provider.inner.state_root,
        id,
        provider.scope(&ws).unwrap(),
        &stale,
    );
    fixture.provider = fixture.provider.with_idle_limits(Default::default());
    (fixture, ws, stale, inspector)
}

#[tokio::test]
async fn memory_precedes_disk_and_hot_ttl_changes_use_the_original_observation_time() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let fixture = ProbeFixture::start("model-memory", &[]).await;
    fixture.release_gate();
    let ws = fixture.workspace("main");
    let ttl = Arc::new(AtomicU64::new(86400));
    let policy = ttl.clone();
    let provider = fixture
        .provider
        .clone()
        .with_cache_policy(move || talos_config::AcpConfig {
            model_catalog_ttl_secs: policy.load(Ordering::Relaxed),
            ..Default::default()
        });
    let read = || provider.provider_catalog(&ws, false);
    let (a, b) = tokio::join!(read(), read());
    let first = a.unwrap();
    assert_eq!(first, b.unwrap());
    fixture.wait_exited(1).await;
    let scope = provider.scope(&ws).unwrap();
    let slots = &provider.inner.catalogs;
    let mut disk = first.clone();
    disk.refreshed_at = Some(first.refreshed_at.unwrap() - 60_000);
    snapshot::save(&provider.inner.state_root, "model-memory", scope, &disk);
    assert_eq!(read().await.unwrap(), first);
    assert_eq!(
        slots.values.policy().time_to_live(),
        Some(Duration::from_secs(300))
    );
    slots.values.invalidate(&scope);
    assert_eq!(read().await.unwrap(), disk);
    assert_eq!(line_count(&fixture.exited()), 1);

    ttl.store(1, Ordering::Relaxed);
    assert_eq!(read().await.unwrap(), disk);
    fixture.wait_exited(2).await;
    let updated = provider.cached_catalog(scope).unwrap();
    assert_ne!(updated.refreshed_at, disk.refreshed_at);
    assert_eq!(
        snapshot::load(&provider.inner.state_root, "model-memory", scope).unwrap(),
        *updated
    );

    ttl.store(0, Ordering::Relaxed);
    read().await.unwrap();
    read().await.unwrap();
    fixture.wait_exited(4).await;
    assert_eq!(
        snapshot::load(&provider.inner.state_root, "model-memory", scope).unwrap(),
        *updated
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn prefetch_waits_for_expired_routes_while_display_reads_return_immediately() {
    use talos_agent::AgentProvider;
    let (fixture, ws, stale, gate) = stale_fixture("model-prefetch").await;
    let provider = &fixture.provider;
    let mut prefetch = Box::pin(provider.prefetch_model_catalog(&ws));
    tokio::select! {
        result = &mut prefetch => panic!("prefetch released its slot early: {result:?}"),
        result = tokio::time::timeout(Duration::from_secs(5), gate.entered.notified()) => result.unwrap(),
    }
    let display = tokio::time::timeout(
        Duration::from_secs(2),
        provider.provider_catalog(&ws, false),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(display, stale);
    let (routes, (), prepared) = tokio::join!(
        biased;
        provider.current_catalog(&ws),
        async { gate.release.notify_one() },
        prefetch,
    );
    prepared.unwrap();
    assert_ne!(routes.unwrap().refreshed_at, stale.refreshed_at);
    provider.prefetch_model_catalog(&ws).await.unwrap();
    fixture.wait_exited(2).await;
    assert_eq!(line_count(&fixture.exited()), 2);
    fixture.shutdown().await;
}

#[tokio::test]
async fn expired_reads_do_not_wait_and_manual_refresh_joins_the_single_probe() {
    let (fixture, ws, stale, gate) = stale_fixture("model-stale").await;
    let provider = &fixture.provider;
    let scope = provider.scope(&ws).unwrap();
    let read = || {
        tokio::time::timeout(
            Duration::from_secs(2),
            provider.provider_catalog(&ws, false),
        )
    };
    assert_eq!(read().await.unwrap().unwrap(), stale);
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    // Even if Moka evicts the value, the active probe must remain exclusive.
    provider.inner.catalogs.values.invalidate(&scope);
    for _ in 0..5 {
        assert_eq!(read().await.unwrap().unwrap(), stale);
    }
    let (manual, ()) = tokio::join!(
        biased;
        provider.provider_catalog(&ws, true),
        async { gate.release.notify_one() },
    );
    let current = manual.unwrap();
    assert_ne!(current.refreshed_at, stale.refreshed_at);
    assert_eq!(read().await.unwrap().unwrap(), current);
    assert_eq!(
        snapshot::load(&provider.inner.state_root, "model-stale", scope).unwrap(),
        current
    );
    fixture.wait_exited(2).await;
    assert_eq!(line_count(&fixture.exited()), 2);
    fixture.shutdown().await;
}

#[tokio::test]
async fn failed_refresh_retains_the_snapshot_and_manual_retry_bypasses_backoff() {
    use std::sync::atomic::Ordering;
    let (fixture, ws, stale, gate) = stale_fixture("model-retry").await;
    let provider = &fixture.provider;
    let scope = provider.scope(&ws).unwrap();
    gate.fail.store(true, Ordering::Relaxed);
    gate.release.notify_one();
    assert_eq!(provider.provider_catalog(&ws, false).await.unwrap(), stale);
    fixture.wait_exited(2).await;
    assert!(provider
        .inner
        .catalogs
        .refreshes
        .backoff
        .contains_key(&scope));
    for _ in 0..3 {
        assert_eq!(provider.provider_catalog(&ws, false).await.unwrap(), stale);
    }
    assert!(provider
        .inner
        .catalogs
        .refreshes
        .flights
        .for_scope(scope)
        .try_lock()
        .is_ok());
    gate.release.notify_one();
    let error = provider.provider_catalog(&ws, true).await.unwrap_err();
    assert!(error.to_string().contains("fixture catalog refresh failed"));
    assert_eq!(
        snapshot::load(&provider.inner.state_root, "model-retry", scope).unwrap(),
        stale
    );
    gate.fail.store(false, Ordering::Relaxed);
    gate.release.notify_one();
    let recovered = provider.provider_catalog(&ws, true).await.unwrap();
    assert_ne!(recovered.refreshed_at, stale.refreshed_at);
    assert!(!provider
        .inner
        .catalogs
        .refreshes
        .backoff
        .contains_key(&scope));
    assert_eq!(
        provider.provider_catalog(&ws, false).await.unwrap(),
        recovered
    );
    fixture.shutdown().await;
}

#[tokio::test]
async fn shutdown_cancels_a_stalled_catalog_refresh_without_overwriting_the_snapshot() {
    use talos_agent::AgentProvider;
    let (fixture, ws, stale, gate) = stale_fixture("model-shutdown").await;
    let provider = &fixture.provider;
    let scope = provider.scope(&ws).unwrap();
    assert_eq!(provider.provider_catalog(&ws, false).await.unwrap(), stale);
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    tokio::time::timeout(
        Duration::from_secs(5),
        provider.shutdown(fixture.control.clone()),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(
        snapshot::load(&provider.inner.state_root, "model-shutdown", scope).unwrap(),
        stale
    );
    assert!(provider
        .inner
        .catalogs
        .refreshes
        .flights
        .for_scope(scope)
        .try_lock()
        .is_ok());
}

#[derive(Default)]
struct AccountInspector {
    entered: tokio::sync::Notify,
    release: tokio::sync::Notify,
    replies:
        SyncMutex<std::collections::VecDeque<AgentResult<Vec<talos_types::AgentProviderAccount>>>>,
}

impl crate::AcpProviderInspector for AccountInspector {
    fn catalog_accounts<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> crate::InspectFuture<'a, AgentResult<Vec<talos_types::AgentProviderAccount>>> {
        Box::pin(async move {
            let reply = self
                .replies
                .lock()
                .unwrap()
                .pop_front()
                .expect("unexpected account probe");
            if ctx.refresh {
                self.entered.notify_one();
                self.release.notified().await;
            }
            reply
        })
    }
}

fn subscription(used: f64) -> Vec<talos_types::AgentProviderAccount> {
    vec![talos_types::AgentProviderAccount {
        label: None,
        status: talos_types::AgentAccountStatus {
            authentication: Some(talos_types::AgentAuthenticationState::Authenticated),
            billing_mode: Some(talos_types::AgentBillingMode::Subscription),
            quota: Some(vec![talos_types::AgentQuotaPool {
                name: None,
                state: Some(talos_types::AgentQuotaPoolState::Available),
                meters: vec![talos_types::AgentQuotaMeter {
                    window: Some("PT5H".into()),
                    used_percent: Some(used),
                    used: None,
                    remaining: None,
                    limit: None,
                    unit: None,
                    resets_at: None,
                    disabled: None,
                }],
            }]),
        },
    }]
}

#[tokio::test]
async fn stale_account_reads_share_a_refresh_and_keep_their_observation_on_failure() {
    use std::sync::atomic::{AtomicU64, Ordering};
    let fixture = ProbeFixture::start("stale-account", &[]).await;
    fixture.release_gate();
    let ws = fixture.workspace("main");
    let gate = Arc::new(AccountInspector::default());
    gate.replies.lock().unwrap().extend([
        Ok(subscription(10.0)),
        Ok(subscription(20.0)),
        Err(TalosError::internal("temporarily unavailable")),
        Ok(subscription(30.0)),
        Ok(subscription(40.0)),
        Ok(subscription(50.0)),
    ]);
    let ttl = Arc::new(AtomicU64::new(300));
    let policy = ttl.clone();
    let provider = fixture
        .provider
        .clone()
        .with_inspector(gate.clone())
        .with_cache_policy(move || talos_config::AcpConfig {
            account_status_ttl_secs: policy.load(Ordering::Relaxed),
            ..Default::default()
        });
    let scope = provider.scope(&ws).unwrap();
    let read = |refresh| provider.read_accounts(&ws, AgentProviderKind::Codex, refresh);
    let first = read(false).await.unwrap();
    assert_eq!(first.accounts, subscription(10.0));
    assert_eq!(read(false).await.unwrap(), first);
    ttl.store(30, Ordering::Relaxed);
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(2), read(false))
            .await
            .unwrap()
            .unwrap(),
        first
    );
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    assert_eq!(read(false).await.unwrap(), first);
    let (joined, ()) = tokio::join!(biased; read(true), async { gate.release.notify_one() });
    let updated = joined.unwrap();
    assert_eq!(updated.accounts, subscription(20.0));

    FRESH_ACCOUNTS.invalidate(&scope);
    assert_eq!(read(false).await.unwrap(), updated);
    tokio::time::timeout(Duration::from_secs(5), gate.entered.notified())
        .await
        .unwrap();
    gate.release.notify_one();
    let flight = ACCOUNT_REFRESHES.flights.for_scope(scope);
    drop(
        tokio::time::timeout(Duration::from_secs(5), flight.lock())
            .await
            .unwrap(),
    );
    assert!(ACCOUNT_REFRESHES.backoff.contains_key(&scope));
    assert_eq!(read(false).await.unwrap(), updated);
    gate.release.notify_one();
    assert_eq!(read(true).await.unwrap().accounts, subscription(30.0));
    assert!(!ACCOUNT_REFRESHES.backoff.contains_key(&scope));
    ttl.store(0, Ordering::Relaxed);
    assert_eq!(read(false).await.unwrap().accounts, subscription(40.0));
    assert_eq!(read(false).await.unwrap().accounts, subscription(50.0));
    assert!(!LAST_ACCOUNTS.contains_key(&scope));
    assert!(!FRESH_ACCOUNTS.contains_key(&scope));
    assert!(provider.cached_catalog(scope).is_none());
    fixture.shutdown().await;
}

#[tokio::test]
async fn explicit_sign_out_empty_responses_and_auth_failures_discard_old_quota() {
    let fixture = ProbeFixture::start("account-signout", &[]).await;
    fixture.release_gate();
    let ws = fixture.workspace("main");
    let gate = Arc::new(AccountInspector::default());
    let mut signed_out = subscription(10.0);
    signed_out[0].status.authentication =
        Some(talos_types::AgentAuthenticationState::Unauthenticated);
    gate.replies.lock().unwrap().extend([
        Ok(subscription(10.0)),
        Ok(signed_out),
        Ok(subscription(20.0)),
        Ok(Vec::new()),
        Ok(subscription(30.0)),
        Err(TalosError::new(
            talos_error::ErrorCode::Unauthenticated,
            "signed out",
        )),
        Ok(Vec::new()),
    ]);
    let provider = fixture
        .provider
        .clone()
        .with_idle_limits(Default::default())
        .with_inspector(gate.clone());
    let scope = provider.scope(&ws).unwrap();
    let read = |refresh| provider.read_accounts(&ws, AgentProviderKind::Codex, refresh);
    let force = || async {
        gate.release.notify_one();
        read(true).await
    };
    assert_eq!(read(false).await.unwrap().accounts, subscription(10.0));
    assert!(force().await.unwrap().accounts[0].status.quota.is_none());
    assert!(LAST_ACCOUNTS.get(&scope).unwrap().accounts[0]
        .status
        .quota
        .is_none());
    assert_eq!(force().await.unwrap().accounts, subscription(20.0));
    assert!(force().await.unwrap().accounts.is_empty());
    assert!(LAST_ACCOUNTS.get(&scope).unwrap().accounts.is_empty());
    assert_eq!(force().await.unwrap().accounts, subscription(30.0));
    assert!(force()
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::Unauthenticated));
    assert!(!FRESH_ACCOUNTS.contains_key(&scope));
    assert!(!LAST_ACCOUNTS.contains_key(&scope));
    assert!(read(false).await.unwrap().accounts.is_empty());
    fixture.shutdown().await;
}
