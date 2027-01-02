use super::*;

#[tokio::test]
async fn account_refresh_retains_last_success_and_obeys_reloaded_ttl() {
    let entry = Observation::default();
    let ttl = Duration::from_secs(talos_config::AcpConfig::default().account_status_ttl_secs);
    assert_eq!(ttl, Duration::from_secs(300));
    let read = |value| async move { Ok(value) };
    assert_eq!(entry.read(ttl, false, read(1)).await.unwrap(), 1);
    assert_eq!(entry.read(ttl, false, read(2)).await.unwrap(), 1);
    assert_eq!(entry.read(ttl, true, read(3)).await.unwrap(), 3);
    let failed = async { Err(TalosError::internal("fixture failed")) };
    assert!(entry.read(ttl, true, failed).await.is_err());
    assert_eq!(entry.read(ttl, false, read(4)).await.unwrap(), 3);
    assert_eq!(entry.read(Duration::ZERO, false, read(5)).await.unwrap(), 5);
}

#[tokio::test]
async fn overlapping_refreshes_share_a_fill_even_without_reuse() {
    let entry = Observation::default();
    let (first, second) = tokio::join!(
        biased;
        entry.read(Duration::ZERO, true, async {
            tokio::task::yield_now().await;
            Ok(1)
        }),
        entry.read(Duration::ZERO, true, async { panic!("duplicate probe") })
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
