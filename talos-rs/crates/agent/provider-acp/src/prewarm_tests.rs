use super::*;
use std::collections::BTreeMap;
use talos_agent::{
    AgentOperationControl, AgentProvider, AgentSession, AgentSessionContext, SessionTurnParams,
};
use talos_agent_api::{
    AgentMessage, AgentMessageBlock, AgentMessageBlockContent, AgentMessageBlockStatus,
    AgentMessageRole, AgentMessageStatus, AgentTurnRef,
};
use talos_types::{AgentProviderKind, AgentUserContent, SessionKind};

struct PrewarmTestHarness {
    dir: tempfile::TempDir,
    log: PathBuf,
    bindings: Arc<crate::InMemoryAcpBindingStore>,
    provider: crate::AcpProvider,
    _run: talos_run_control::ActiveRunControl,
    control: AgentOperationControl,
}

impl PrewarmTestHarness {
    async fn start(
        provider_id: &str,
        enable_prewarm: bool,
        debounce_ms: u64,
        ttl_secs: u64,
    ) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let log = dir.path().join(format!("{provider_id}.jsonl"));
        let script = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent.py");
        let bindings = Arc::new(crate::InMemoryAcpBindingStore::new());
        let invalid =
            || talos_error::TalosError::new(talos_error::ErrorCode::InvalidRequest, "unused");
        let mut provider = crate::AcpProvider::new(
            crate::AcpProviderParams {
                host: None,
                session_artifacts: false,
                provider_id: provider_id.into(),
                command: PathBuf::from("python3"),
                args: vec![script.display().to_string(), log.display().to_string()],
                env: BTreeMap::new(),
                state_root: dir.path().join("state"),
                binding_store: bindings.clone(),
                attachment_reader: Arc::new(move |_| Err(invalid())),
                save_file: Arc::new(move |_, _, _| Box::pin(async move { Err(invalid()) })),
                file_limits: Default::default(),
                memory_reader: Arc::new(crate::tests::DummyMemory),
            },
            crate::PermissionMapping::FixedFullAccess,
        )
        .unwrap()
        .with_idle_limits(talos_config::AcpConfig {
            prewarm_debounce_ms: debounce_ms,
            prewarm_ttl_secs: ttl_secs,
            ..Default::default()
        });
        if enable_prewarm {
            provider = provider.supports_prewarm();
        }
        let run = talos_run_control::ActiveRunControl::new(
            talos_run_control::RunControlScope::Turn(AgentTurnRef::new(provider_id, "provider")),
        );
        let control = AgentOperationControl::from_run_control(&run);
        provider.start(control.clone()).await.unwrap();
        Self {
            dir,
            log,
            bindings,
            provider,
            _run: run,
            control,
        }
    }

    fn workspace(&self, id: &str) -> EffectiveWorkspace {
        let root = self.dir.path().join(format!("ws-{id}"));
        std::fs::create_dir_all(&root).unwrap();
        EffectiveWorkspace {
            workspace_id: id.into(),
            user_id: "user-1".into(),
            root,
        }
    }

    fn method_count(&self, method: &str) -> usize {
        let Ok(raw) = std::fs::read_to_string(&self.log) else {
            return 0;
        };
        raw.lines()
            .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
            .filter(|v| v.get("method").and_then(|m| m.as_str()) == Some(method))
            .count()
    }

    async fn wait_method_count(&self, method: &str, expected: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.method_count(method) < expected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("timed out waiting for fixture method call");
    }

    async fn wait_slots(&self, expected: usize) {
        tokio::time::timeout(Duration::from_secs(10), async {
            while self.provider.inner.prewarm.available_slots() != expected {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("timed out waiting for prewarm worker slots");
    }

    async fn run_first_turn_with_control(
        &self,
        ws: &EffectiveWorkspace,
        session_id: &str,
        working_directory: Option<PathBuf>,
        session_control: AgentOperationControl,
    ) -> crate::AcpSession {
        let context = AgentSessionContext {
            session_kind: SessionKind::Standard,
            workspace: ws.clone(),
            provider_kind: AgentProviderKind::Codex,
            bound_agent_id: None,
            session_id: session_id.into(),
            definition: None,
        };
        let session = self
            .provider
            .session(context.clone(), session_control)
            .await
            .unwrap();
        let turn_run = talos_run_control::ActiveRunControl::new(
            talos_run_control::RunControlScope::Turn(AgentTurnRef::new(session_id, "turn-1")),
        );
        let turn_control = AgentOperationControl::from_run_control(&turn_run);
        let (event_pipeline, events, mut sink_rx) =
            talos_agent::AgentEventPipeline::fresh(AgentTurnRef::new(session_id, "turn-1"));
        event_pipeline
            .record(talos_agent_api::AgentEventPayload::TurnStarted(
                talos_agent_api::AgentTurnStarted {},
            ))
            .await
            .unwrap();
        let (_in_tx, input) = talos_agent::SessionTurnInputReceiver::channel();
        let agent_ctx = talos_agent::AgentContext {
            tree_identity: talos_types::SessionTreeIdentity::Primary,
            history_cursor: None,
            session: context,
            turn_id: "turn-1".into(),
            project_id: None,
            working_directory,
            environment: None,
            model: None,
            model_selection: talos_types::ModelSelection {
                model_ref: talos_config::ModelRef {
                    provider: self.provider.inner.provider_id.clone(),
                    id: "opaque-small".into(),
                },
                reasoning_effort: None,
                agent_options: Some(BTreeMap::new()),
            },
            permission_mode: None,
        };
        let params = SessionTurnParams {
            context: agent_ctx,
            initial_input: AgentMessage {
                message_id: "msg-1".into(),
                turn_id: "turn-1".into(),
                role: AgentMessageRole::User,
                status: AgentMessageStatus::Completed,
                blocks: vec![AgentMessageBlock {
                    block_id: "blk-1".into(),
                    status: AgentMessageBlockStatus::Completed,
                    content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                        text: "fast".into(),
                    }),
                    started_at: 1,
                    completed_at: Some(1),
                }],
                created_at: 1,
                completed_at: Some(1),
            },
            continuation: None,
            input,
            events,
            control: turn_control,
        };
        let drain = tokio::spawn(async move { while sink_rx.recv().await.is_some() {} });
        let result = session.turn(params).await.unwrap();
        assert!(matches!(
            result,
            talos_agent::SessionTurnResult::Completed { .. }
        ));
        drop(event_pipeline);
        let _ = drain.await;
        session
    }

    async fn run_first_turn(
        &self,
        ws: &EffectiveWorkspace,
        session_id: &str,
        working_directory: Option<PathBuf>,
    ) -> crate::AcpSession {
        self.run_first_turn_with_control(ws, session_id, working_directory, self.control.clone())
            .await
    }

    async fn shutdown(self) {
        self.provider.shutdown(self.control).await.unwrap();
    }
}

#[tokio::test]
async fn prewarm_adopts_without_duplicate_session_or_speculative_binding() {
    let harness = PrewarmTestHarness::start("prewarm-adopt", true, 20, 30).await;
    let ws = harness.workspace("main");

    harness
        .provider
        .prewarm_standard_session(&ws)
        .await
        .unwrap();
    harness.wait_method_count("session/new", 1).await;

    let binding_key = crate::AcpBindingKey::from_context(
        "prewarm-adopt",
        &AgentSessionContext {
            session_kind: SessionKind::Standard,
            workspace: ws.clone(),
            provider_kind: AgentProviderKind::Codex,
            bound_agent_id: None,
            session_id: "chat-1".into(),
            definition: None,
        },
    );
    assert!(
        crate::AcpBindingStore::load(harness.bindings.as_ref(), &binding_key)
            .await
            .unwrap()
            .is_none()
    );

    let session_run = talos_run_control::ActiveRunControl::new(
        talos_run_control::RunControlScope::Turn(AgentTurnRef::new("chat-1", "session")),
    );
    let session_control = AgentOperationControl::from_run_control(&session_run);
    let session = harness
        .run_first_turn_with_control(&ws, "chat-1", None, session_control.clone())
        .await;
    assert_eq!(harness.provider.inner.prewarm.len(), 0);
    assert_eq!(harness.method_count("session/new"), 1);
    assert!(
        crate::AcpBindingStore::load(harness.bindings.as_ref(), &binding_key)
            .await
            .unwrap()
            .is_some()
    );
    harness.wait_slots(MAX_PREWARM_CANDIDATES).await;

    // Adopted connection observes per-session cancellation.
    let _ = Arc::new(session_run)
        .settle(talos_run_control::RunTermination::Cancelled {
            policy: talos_run_control::CancellationPolicy {
                grace: Duration::from_secs(1),
            },
        })
        .await;
    tokio::time::timeout(Duration::from_secs(5), async {
        while session.existing_handle().await.is_some() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("adopted connection must stop when session control cancels");

    harness.shutdown().await;
}

#[tokio::test]
async fn prewarm_immediate_send_bypasses_debounce_without_duplicate() {
    // 10s debounce would fail if immediate first send waited for debounce.
    let harness = PrewarmTestHarness::start("prewarm-bypass", true, 10_000, 30).await;
    let ws = harness.workspace("bypass");

    harness
        .provider
        .prewarm_standard_session(&ws)
        .await
        .unwrap();
    assert_eq!(harness.provider.inner.prewarm.len(), 1);

    let session = tokio::time::timeout(
        Duration::from_secs(5),
        harness.run_first_turn(&ws, "chat-bypass", None),
    )
    .await
    .expect("immediate first send must bypass remaining debounce");
    assert_eq!(harness.provider.inner.prewarm.len(), 0);
    assert_eq!(harness.method_count("session/new"), 1);
    harness.wait_slots(MAX_PREWARM_CANDIDATES).await;

    session.close(harness.control.clone()).await.unwrap();
    harness.shutdown().await;
}

#[tokio::test]
async fn prewarm_concurrent_first_turns_adopt_at_most_once() {
    let harness = PrewarmTestHarness::start("prewarm-race", true, 0, 30).await;
    let ws = harness.workspace("race");

    harness
        .provider
        .prewarm_standard_session(&ws)
        .await
        .unwrap();
    harness.wait_method_count("session/new", 1).await;

    let (s1, s2) = tokio::join!(
        harness.run_first_turn(&ws, "chat-a", None),
        harness.run_first_turn(&ws, "chat-b", None),
    );
    assert_eq!(harness.method_count("session/new"), 2);
    harness.wait_slots(MAX_PREWARM_CANDIDATES).await;

    s1.close(harness.control.clone()).await.unwrap();
    s2.close(harness.control.clone()).await.unwrap();
    harness.shutdown().await;
}

#[tokio::test]
async fn prewarm_discard_eviction_and_ttl_expiry_reap_cleanly() {
    // 1. Cancel during debounce never spawns a process.
    let debounced = PrewarmTestHarness::start("prewarm-debounce-cancel", true, 5_000, 30).await;
    let ws1 = debounced.workspace("debounce");
    debounced
        .provider
        .prewarm_standard_session(&ws1)
        .await
        .unwrap();
    assert_eq!(debounced.provider.inner.prewarm.len(), 1);
    debounced
        .provider
        .discard_prewarm_standard_session(&ws1)
        .await;
    assert_eq!(debounced.provider.inner.prewarm.len(), 0);
    debounced.wait_slots(MAX_PREWARM_CANDIDATES).await;
    assert!(!debounced.log.exists());
    debounced.shutdown().await;

    // 2. Discard ready candidate returns immediately and worker closes + reaps.
    let ready = PrewarmTestHarness::start("prewarm-ready-discard", true, 0, 30).await;
    let ws2 = ready.workspace("ready");
    ready.provider.prewarm_standard_session(&ws2).await.unwrap();
    ready.wait_method_count("session/new", 1).await;
    ready.provider.discard_prewarm_standard_session(&ws2).await;
    assert_eq!(ready.provider.inner.prewarm.len(), 0);
    ready.wait_method_count("session/close", 1).await;
    ready.wait_slots(MAX_PREWARM_CANDIDATES).await;
    ready.shutdown().await;

    // 3. TTL expiry removes and closes the candidate automatically.
    let expiring = PrewarmTestHarness::start("prewarm-ttl", true, 0, 1).await;
    let ws3 = expiring.workspace("ttl");
    expiring
        .provider
        .prewarm_standard_session(&ws3)
        .await
        .unwrap();
    expiring.wait_method_count("session/new", 1).await;
    expiring.wait_method_count("session/close", 1).await;
    assert_eq!(expiring.provider.inner.prewarm.len(), 0);
    expiring.wait_slots(MAX_PREWARM_CANDIDATES).await;
    expiring.shutdown().await;

    // 4. Bounded pool evicts oldest on overflow and closes it cleanly.
    let bounded = PrewarmTestHarness::start("prewarm-bounded", true, 0, 30).await;
    for i in 0..MAX_PREWARM_CANDIDATES {
        let ws = bounded.workspace(&format!("w-{i}"));
        bounded
            .provider
            .prewarm_standard_session(&ws)
            .await
            .unwrap();
    }
    bounded
        .wait_method_count("session/new", MAX_PREWARM_CANDIDATES)
        .await;
    let overflow = bounded.workspace("overflow");
    bounded
        .provider
        .prewarm_standard_session(&overflow)
        .await
        .unwrap();
    bounded.wait_method_count("session/close", 1).await;
    assert!(bounded.provider.inner.prewarm.len() <= MAX_PREWARM_CANDIDATES);
    bounded.shutdown().await;
}

#[tokio::test]
async fn prewarm_hot_disable_retires_candidates_on_reselection_or_first_turn() {
    use std::sync::atomic::{AtomicU64, Ordering};

    let mut harness = PrewarmTestHarness::start("prewarm-hot-disable", true, 0, 30).await;
    let ttl = Arc::new(AtomicU64::new(30));
    let policy = ttl.clone();
    harness.provider = harness
        .provider
        .with_cache_policy(move || talos_config::AcpConfig {
            prewarm_ttl_secs: policy.load(Ordering::Relaxed),
            prewarm_debounce_ms: 0,
            ..Default::default()
        });
    let a = harness.workspace("a");
    let b = harness.workspace("b");
    for ws in [&a, &b] {
        harness.provider.prewarm_standard_session(ws).await.unwrap();
    }
    harness.wait_method_count("session/new", 2).await;
    ttl.store(0, Ordering::Relaxed);
    harness.provider.prewarm_standard_session(&a).await.unwrap();
    harness.wait_method_count("session/close", 1).await;
    let session = harness.run_first_turn(&b, "chat-b", None).await;
    harness.wait_method_count("session/close", 2).await;
    assert_eq!(harness.method_count("session/new"), 3);
    assert_eq!(harness.provider.inner.prewarm.len(), 0);
    session.close(harness.control.clone()).await.unwrap();
    harness.shutdown().await;
}

#[tokio::test]
async fn prewarm_disabled_missing_dir_or_mismatched_cwd_falls_back_safely() {
    // Non-opted-in provider (Antigravity/Pi/custom) never prewarms.
    let disabled = PrewarmTestHarness::start("prewarm-optout", false, 0, 30).await;
    let ws_off = disabled.workspace("off");
    disabled
        .provider
        .prewarm_standard_session(&ws_off)
        .await
        .unwrap();
    assert_eq!(disabled.provider.inner.prewarm.len(), 0);
    assert!(!disabled.log.exists());
    disabled.shutdown().await;

    // Config prewarm_ttl_secs = 0 disables prewarming cleanly.
    let zero_ttl = PrewarmTestHarness::start("prewarm-zero-ttl", true, 0, 0).await;
    let ws_zero = zero_ttl.workspace("zero");
    zero_ttl
        .provider
        .prewarm_standard_session(&ws_zero)
        .await
        .unwrap();
    assert_eq!(zero_ttl.provider.inner.prewarm.len(), 0);
    assert!(!zero_ttl.log.exists());
    zero_ttl.shutdown().await;

    // Missing workspace dir is never created speculatively.
    let missing = PrewarmTestHarness::start("prewarm-missing-dir", true, 0, 30).await;
    let missing_root = missing.dir.path().join("does-not-exist");
    let ws_missing = EffectiveWorkspace {
        workspace_id: "missing".into(),
        user_id: "user-1".into(),
        root: missing_root.clone(),
    };
    missing
        .provider
        .prewarm_standard_session(&ws_missing)
        .await
        .unwrap();
    assert!(!missing_root.exists());
    assert_eq!(missing.provider.inner.prewarm.len(), 0);
    missing.shutdown().await;

    // Mismatched working_directory does not adopt the workspace-root prewarm.
    let mismatch = PrewarmTestHarness::start("prewarm-mismatch", true, 0, 30).await;
    let ws_m = mismatch.workspace("m");
    let other_dir = mismatch.dir.path().join("other-project");
    std::fs::create_dir_all(&other_dir).unwrap();
    mismatch
        .provider
        .prewarm_standard_session(&ws_m)
        .await
        .unwrap();
    mismatch.wait_method_count("session/new", 1).await;
    let session = mismatch
        .run_first_turn(&ws_m, "chat-other-dir", Some(other_dir))
        .await;
    assert_eq!(mismatch.method_count("session/new"), 2);
    session.close(mismatch.control.clone()).await.unwrap();
    mismatch.shutdown().await;
}
