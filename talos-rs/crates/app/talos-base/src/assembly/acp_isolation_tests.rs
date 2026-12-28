use super::*;
use talos_agent::ProviderInstanceKey;
use talos_service::agents::InstanceHarnesses;
use talos_service::test_support::harness::bind_harness_for_test;
use talos_service::workspace::WorktreeService;
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_types::{AgentProviderKind, GitPlacement, WorktreeCommand, WorktreeRequest};

fn shared_session_ctx(
    user_id: &str,
    workspace_id: &str,
    root: &Path,
    session_id: &str,
) -> AgentSessionContext {
    AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: workspace_id.into(),
            user_id: user_id.into(),
            root: root.to_path_buf(),
        },
        provider_kind: AgentProviderKind::Codex,
        bound_agent_id: None,
        session_id: session_id.into(),
        definition: None,
    }
}

fn shared_run_params(session: AgentSessionContext, turn_id: &str, text: &str) -> AgentRunParams {
    let identity = AgentTurnRef::new(session.session_id.clone(), turn_id);
    let mut params = run_params(
        identity,
        &format!("input-{}-{turn_id}", session.workspace.user_id),
    );
    params.context.session = session;
    params.context.model = None;
    params.context.model_selection.model_ref.provider = "fixture".into();
    params.context.model_selection.agent_options = Some(BTreeMap::new());
    params.context.model_selection.model_ref.id = "opaque-small".into();
    params.context.permission_mode = None;
    params.input.blocks = vec![block(AgentUserContent::Text { text: text.into() })];
    params
}

fn init_git_repo(repo: &Path) {
    std::fs::create_dir_all(repo).unwrap();
    for args in [
        vec!["init", "--initial-branch=main", "--template="],
        vec![
            "-c",
            "user.name=Test",
            "-c",
            "user.email=test@example.test",
            "-c",
            "commit.gpgsign=false",
            "commit",
            "--allow-empty",
            "-m",
            "Initial",
        ],
    ] {
        assert!(std::process::Command::new("git")
            .current_dir(repo)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
}

#[tokio::test]
async fn shared_harness_isolates_processes_across_owners_and_reuses_them_across_turns() {
    let home1 = tempfile::tempdir().unwrap();
    let home2 = tempfile::tempdir().unwrap();
    let ws_a = home1.path().join("ws-alice");
    let ws_b = home1.path().join("ws-bob");
    let ws_scope2 = home2.path().join("ws-alice");
    for dir in [&ws_a, &ws_b, &ws_scope2] {
        std::fs::create_dir_all(dir).unwrap();
    }
    let log1 = home1.path().join("native.jsonl");
    let log2 = home2.path().join("native.jsonl");
    let journal1 = Arc::new(
        talos_store::SqliteExecutionStore::open(&home1.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );
    let journal2 = Arc::new(
        talos_store::SqliteExecutionStore::open(&home2.path().join("execution.sqlite"))
            .await
            .unwrap(),
    );

    let key = ProviderInstanceKey::Shared(AgentProviderKind::Codex);
    let concrete1 = bind_harness_for_test(
        AgentProviderKind::Codex,
        None,
        make_provider(home1.path(), &log1, journal1.clone(), "agent.py"),
        journal1.clone(),
    );
    let concrete2 = bind_harness_for_test(
        AgentProviderKind::Codex,
        None,
        make_provider(home2.path(), &log2, journal2.clone(), "agent.py"),
        journal2.clone(),
    );
    let harnesses1 = InstanceHarnesses::new([(key.clone(), concrete1)]);
    let harnesses2 = InstanceHarnesses::new([(key.clone(), concrete2)]);

    // Ordinary sessions in scope 1 share the exact same Shared(Codex) harness instance,
    // while scope 2 has a separate instance.
    let lookup_a = harnesses1.harness(&key).unwrap();
    let lookup_b = harnesses1.harness(&key).unwrap();
    let lookup_scope2 = harnesses2.harness(&key).unwrap();
    assert!(Arc::ptr_eq(&lookup_a, &lookup_b));
    assert!(!Arc::ptr_eq(&lookup_a, &lookup_scope2));

    let alice_ctx = shared_session_ctx("alice", "ws-1", &ws_a, "alice-sid");
    let bob_ctx = shared_session_ctx("bob", "ws-2", &ws_b, "bob-sid");
    let scope2_ctx = shared_session_ctx("alice", "ws-1", &ws_scope2, "alice-sid");

    let mut alice_exec = lookup_a
        .start(shared_run_params(
            alice_ctx.clone(),
            "turn-alice",
            "before-echo-cancel",
        ))
        .await
        .unwrap();
    alice_exec.admission.permit.consume().await.unwrap();
    wait_block_started(
        &mut alice_exec.events,
        "alice prompt must start before concurrent bob run and cancellation",
    )
    .await;

    // Concurrent Turn for bob on the same Shared(Codex) instance
    // succeeds with an isolated session_cache entry and native session ID.
    let (bob_events, bob_settlement) = invoke(
        lookup_b.as_ref(),
        shared_run_params(bob_ctx.clone(), "turn-bob", "fast"),
    )
    .await;
    finished(bob_settlement);
    assert!(!bob_events.is_empty());

    // Cancel only alice's Turn.
    let outcome = lookup_a
        .interrupt(AgentInterruptParams {
            provider_kind: AgentProviderKind::Codex,
            bound_agent_id: None,
            identity: AgentTurnRef::new("alice-sid", "turn-alice"),
        })
        .await
        .unwrap();
    assert_eq!(outcome, AgentInterruptOutcome::Cancelled);
    let err = drain_finished(alice_exec.events, alice_exec.settlement)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Cancelled));

    // Alice can still run another Turn after cancellation without reinitializing Connection.
    let (_, after_cancel) = invoke(
        lookup_a.as_ref(),
        shared_run_params(alice_ctx.clone(), "turn-alice-2", "fast"),
    )
    .await;
    finished(after_cancel);

    // Scope 2 runs independently with its own Connection.
    let (_, scope2_settlement) = invoke(
        lookup_scope2.as_ref(),
        shared_run_params(scope2_ctx.clone(), "turn-scope2", "fast"),
    )
    .await;
    finished(scope2_settlement);

    // Alice and Bob have separate processes even when their Turns overlap.
    let calls1: Vec<serde_json::Value> = std::fs::read_to_string(&log1)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        calls1
            .iter()
            .filter(|c| c["method"] == "initialize")
            .count(),
        2,
    );
    let pids: Vec<_> = calls1
        .iter()
        .filter(|c| c["method"] == "session/prompt")
        .map(|c| c["pid"].as_u64().unwrap())
        .collect();
    assert_ne!(pids[0], pids[1]);
    assert_eq!(pids[0], pids[2]);
    let new_cwds: Vec<&str> = calls1
        .iter()
        .filter(|c| c["method"] == "session/new")
        .map(|c| c["params"]["cwd"].as_str().unwrap())
        .collect();
    assert_eq!(new_cwds.len(), 2);
    assert!(new_cwds.contains(&ws_a.to_str().unwrap()));
    assert!(new_cwds.contains(&ws_b.to_str().unwrap()));

    let calls2: Vec<serde_json::Value> = std::fs::read_to_string(&log2)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert_eq!(
        calls2
            .iter()
            .filter(|c| c["method"] == "initialize")
            .count(),
        1,
        "scope 2 must own its own ACP Connection"
    );

    lookup_a.shutdown(Duration::from_secs(5)).await.unwrap();
    lookup_scope2
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn worktree_directory_check_enforces_original_bound_directory_offline_and_across_restart() {
    use futures_util::StreamExt;

    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    let wt1 = root.join("wt-1");
    let wt2 = root.join("wt-2");
    init_git_repo(&repo);
    for wt in [&wt1, &wt2] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(["worktree", "add", "--detach"])
            .arg(wt)
            .status()
            .unwrap()
            .success());
    }
    let db_path = root.join("execution.sqlite");
    let home = root.join(".talos");

    let build_worktrees = |journal: Arc<talos_store::SqliteExecutionStore>| {
        let bindings: Arc<dyn talos_agent_provider_acp::AcpBindingStore> = Arc::new(
            crate::assembly::binding::SqliteAcpBindingStore(journal.clone()),
        );
        WorktreeService::new(journal, home.clone()).with_directory_change_check(Arc::new(
            move |session, target| {
                let bindings = bindings.clone();
                Box::pin(async move {
                    talos_agent_provider_acp::check_working_directory_change(
                        bindings.as_ref(),
                        &session,
                        target.as_deref(),
                    )
                    .await
                })
            },
        ))
    };

    let run_worktree = |service: &WorktreeService, user: &str, session_id: &str, command| {
        let mut stream = service.execute(
            user.into(),
            WorktreeRequest {
                session_id: session_id.into(),
                operation_id: uuid::Uuid::new_v4().to_string(),
                directory: Some(repo.clone()),
                command,
                caller: None,
                turn_text: Vec::new(),
            },
        );
        async move {
            let mut last = None;
            while let Some(item) = stream.next().await {
                last = Some(item);
            }
            last.unwrap()
        }
    };

    let journal = Arc::new(
        talos_store::SqliteExecutionStore::open(&db_path)
            .await
            .unwrap(),
    );
    let sessions = SqliteSessionStore::new(Arc::new(
        talos_storage::SqliteStorage::new(db_path.to_str().unwrap())
            .await
            .unwrap(),
    ))
    .await
    .unwrap();

    // 1. Kernel session & 2. Unbound external (Codex) session can bind/rebind/unbind freely.
    for (sid, kind) in [
        ("kernel-s", AgentProviderKind::Kernel),
        ("unbound-codex", AgentProviderKind::Codex),
    ] {
        let mut record = talos_store::test_support::test_session_record(sid);
        record.user_id = "alice".into();
        record.provider_kind = kind;
        sessions.insert_session_record(&record).await.unwrap();
        let wt_svc = build_worktrees(journal.clone());
        let bind_wt1 = run_worktree(
            &wt_svc,
            "alice",
            sid,
            WorktreeCommand::Place {
                placement: GitPlacement::BindWorktree {
                    checkout: wt1.clone(),
                },
            },
        )
        .await;
        assert!(bind_wt1.is_ok(), "{sid}: {bind_wt1:?}");
        let unbind = run_worktree(&wt_svc, "alice", sid, WorktreeCommand::Unbind).await;
        assert!(unbind.is_ok(), "{sid}: {unbind:?}");
    }

    // 3. Bound native Codex session: start a real ACP Turn at wt1, then shut down ACP offline.
    let mut native_rec = talos_store::test_support::test_session_record("bound-codex");
    native_rec.user_id = "alice".into();
    native_rec.provider_kind = AgentProviderKind::Codex;
    sessions.insert_session_record(&native_rec).await.unwrap();

    let log = root.join("codex.jsonl");
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agent/provider-acp/tests/fixtures/agent.py");
    let acp = AcpProvider::new(
        AcpProviderParams {
            host: None,
            session_artifacts: false,
            provider_id: "codex".into(),
            command: "python3".into(),
            args: vec![
                script.to_string_lossy().into_owned(),
                log.to_string_lossy().into_owned(),
            ],
            env: BTreeMap::new(),
            state_root: root.join("native-bindings"),
            binding_store: Arc::new(crate::assembly::binding::SqliteAcpBindingStore(
                journal.clone(),
            )),
            file_limits: Default::default(),
            save_file: Arc::new(|_, _, _| panic!("unexpected file save")),
            attachment_reader: Arc::new(|_| panic!("unexpected file access")),
            memory_reader: Arc::new(talos_service::workspace::UserWorkspaceMemoryService::new()),
        },
        talos_agent_provider_acp::PermissionMapping::Modes(&[
            (UserPermissionMode::AskForApproval, "default"),
            (UserPermissionMode::ApproveForMe, "auto"),
        ]),
    )
    .unwrap()
    .with_terminal_stop_grace(Duration::ZERO);
    let harness = bind_harness_for_test(AgentProviderKind::Codex, None, acp, journal.clone());
    let mut ctx = AgentSessionContext::from_saved_ids(
        talos_types::SessionKind::Standard,
        AgentProviderKind::Codex,
        None,
        "bound-codex".into(),
        "default".into(),
        "alice".into(),
    );
    ctx.workspace.root = wt1.clone();
    let mut params = shared_run_params(ctx.clone(), "t1", "fast");
    params.context.model_selection.model_ref.provider = "codex".into();
    params.context.working_directory = Some(wt1.clone());
    finished(invoke(harness.as_ref(), params).await.1);
    shutdown_harness(harness.as_ref()).await;
    drop(harness);

    // External ACP process is now completely offline!
    let wt_svc = build_worktrees(journal.clone());
    assert!(run_worktree(
        &wt_svc,
        "alice",
        "bound-codex",
        WorktreeCommand::Place {
            placement: GitPlacement::BindWorktree {
                checkout: wt1.clone(),
            },
        },
    )
    .await
    .is_ok());
    let relocate_err = run_worktree(
        &wt_svc,
        "alice",
        "bound-codex",
        WorktreeCommand::Place {
            placement: GitPlacement::BindWorktree {
                checkout: wt2.clone(),
            },
        },
    )
    .await
    .unwrap_err();
    assert!(relocate_err.is_code(ErrorCode::Conflict));
    let unbind_err = run_worktree(&wt_svc, "alice", "bound-codex", WorktreeCommand::Unbind)
        .await
        .unwrap_err();
    assert!(unbind_err.is_code(ErrorCode::Conflict));

    // Reopen Store & WorktreeService across restart while external process stays offline.
    drop(wt_svc);
    drop(journal);
    let reopened_journal = Arc::new(
        talos_store::SqliteExecutionStore::open(&db_path)
            .await
            .unwrap(),
    );
    let reopened_wt = build_worktrees(reopened_journal);
    assert!(run_worktree(
        &reopened_wt,
        "alice",
        "bound-codex",
        WorktreeCommand::Place {
            placement: GitPlacement::BindWorktree { checkout: wt1 },
        },
    )
    .await
    .is_ok());
    assert!(run_worktree(
        &reopened_wt,
        "alice",
        "bound-codex",
        WorktreeCommand::Place {
            placement: GitPlacement::BindWorktree { checkout: wt2 },
        },
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::Conflict));
    assert!(run_worktree(
        &reopened_wt,
        "alice",
        "bound-codex",
        WorktreeCommand::Unbind
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::Conflict));
}

#[tokio::test]
async fn durable_sqlite_bindings_enforce_isolation_fail_closed_cleanup_and_snapshot_eviction() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let db_path = root.join("execution.sqlite");
    let storage = Arc::new(
        talos_storage::SqliteStorage::new(db_path.to_str().unwrap())
            .await
            .unwrap(),
    );
    talos_store::migration::run_migrations(
        storage.pool(),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite"),
    )
    .await
    .unwrap();
    let journal = Arc::new(
        talos_store::SqliteExecutionStore::open(&db_path)
            .await
            .unwrap(),
    );
    let sessions = SqliteSessionStore::new(storage.clone()).await.unwrap();

    let mut source_rec = talos_store::test_support::test_session_record("session-1");
    source_rec.user_id = "user-1".into();
    source_rec.provider_kind = AgentProviderKind::Codex;
    sessions.insert_session_record(&source_rec).await.unwrap();

    let log = root.join("native.jsonl");
    let ws_root = root.join("ws");
    std::fs::create_dir_all(&ws_root).unwrap();
    let mut ctx = AgentSessionContext {
        session_kind: talos_types::SessionKind::Standard,
        workspace: talos_config::EffectiveWorkspace {
            workspace_id: "workspace-1".into(),
            user_id: "user-1".into(),
            root: ws_root,
        },
        provider_kind: AgentProviderKind::Codex,
        bound_agent_id: None,
        session_id: "session-1".into(),
        definition: None,
    };

    let make_harness = |j: Arc<talos_store::SqliteExecutionStore>| {
        bind_harness_for_test(
            AgentProviderKind::Codex,
            None,
            make_provider(&root, &log, j.clone(), "agent.py"),
            j,
        )
    };

    let harness = make_harness(journal.clone());
    finished(
        invoke(
            harness.as_ref(),
            shared_run_params(ctx.clone(), "t1", "fast"),
        )
        .await
        .1,
    );

    // Fork onto fork-child before deleting source.
    let fork_target = AgentSessionContext {
        session_id: "fork-child".into(),
        ..ctx.clone()
    };
    talos_service::test_support::fork_execution_history(
        &journal,
        Some(harness.as_ref()),
        ctx.clone(),
        fork_target.clone(),
        "t1",
    )
    .await
    .unwrap();
    let mut child_rec = talos_store::test_support::test_session_record("fork-child");
    child_rec.user_id = "user-1".into();
    child_rec.provider_kind = AgentProviderKind::Codex;
    sessions.insert_session_record(&child_rec).await.unwrap();
    shutdown_harness(harness.as_ref()).await;

    // Delete source session via SqliteSessionStore: source binding is cleaned up,
    // while fork-child's binding remains intact.
    assert!(sessions.delete_session_record("session-1").await.unwrap());
    let src_binding = journal
        .load_native_binding(talos_store::NativeBindingKey {
            provider_id: "fixture",
            provider_kind: AgentProviderKind::Codex,
            workspace_id: "workspace-1",
            user_id: "user-1",
            bound_agent_id: None,
            session_id: "session-1",
        })
        .await
        .unwrap();
    assert!(src_binding.is_none());
    let child_binding = journal
        .load_native_binding(talos_store::NativeBindingKey {
            provider_id: "fixture",
            provider_kind: AgentProviderKind::Codex,
            workspace_id: "workspace-1",
            user_id: "user-1",
            bound_agent_id: None,
            session_id: "fork-child",
        })
        .await
        .unwrap();
    assert!(child_binding.is_some());

    // Evicting state_root (model catalog snapshot directory) leaves durable binding intact.
    let acp_cache_dir = root.join("native-bindings/acp");
    std::fs::create_dir_all(&acp_cache_dir).unwrap();
    std::fs::remove_dir_all(&acp_cache_dir).unwrap();

    // Restart resumes fork-child's exact native session (`session/resume`, no `session/new`).
    let reopened = make_harness(journal.clone());
    let before = std::fs::read_to_string(&log).unwrap().lines().count();
    finished(
        invoke(
            reopened.as_ref(),
            shared_run_params(fork_target.clone(), "t2", "fast"),
        )
        .await
        .1,
    );
    let after_calls: Vec<serde_json::Value> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .skip(before)
        .map(|l| serde_json::from_str(l).unwrap())
        .collect();
    assert!(after_calls.iter().any(|c| c["method"] == "session/resume"));
    assert!(!after_calls.iter().any(|c| c["method"] == "session/new"));

    // Corrupting a binding row in SQLite fails closed on resume (never silently creates a new one).
    journal
        .save_native_binding(
            talos_store::NativeBindingKey {
                provider_id: "fixture",
                provider_kind: AgentProviderKind::Codex,
                workspace_id: "workspace-1",
                user_id: "user-1",
                bound_agent_id: None,
                session_id: "corrupt-s",
            },
            "{corrupt",
        )
        .await
        .unwrap();
    ctx.session_id = "corrupt-s".into();
    let corrupt_err = invoke(
        reopened.as_ref(),
        shared_run_params(ctx.clone(), "t-corrupt", "fast"),
    )
    .await
    .1;
    assert!(matches!(
        corrupt_err,
        AgentRunSettlement::Finished { result: Err(ref e), .. } if e.is_code(ErrorCode::InternalError)
    ));

    // Clear fork-child removes its durable binding row cleanly.
    let child_cursor = journal
        .execution_state(&fork_target)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    reopened
        .clear_session(fork_target, child_cursor)
        .await
        .unwrap();
    assert!(journal
        .load_native_binding(talos_store::NativeBindingKey {
            provider_id: "fixture",
            provider_kind: AgentProviderKind::Codex,
            workspace_id: "workspace-1",
            user_id: "user-1",
            bound_agent_id: None,
            session_id: "fork-child",
        })
        .await
        .unwrap()
        .is_none());
    shutdown_harness(reopened.as_ref()).await;
}

#[tokio::test]
async fn acp_session_close_is_isolated_and_native_restart_resumes() {
    let fixture = Fixture::new().await;
    for (session, turn, input) in [
        ("session-1", "first", "before-echo"),
        ("session-2", "second", "fast"),
    ] {
        fixture.run_ok(session, turn, input).await;
    }
    fixture
        .harness
        .close_session(
            fixture.session.clone(),
            fixture.cursor(&fixture.session).await,
        )
        .await
        .unwrap();
    fixture.run_ok("session-2", "third", "still running").await;
    assert_eq!(fixture.method_count("initialize"), 2);
    let calls = fixture.requests();
    let pids: Vec<_> = calls
        .iter()
        .filter(|c| c["method"] == "session/prompt")
        .map(|c| c["pid"].as_u64().unwrap())
        .collect();
    assert_ne!(pids[0], pids[1]);
    assert_eq!(pids[1], pids[2]);
    assert!(calls
        .iter()
        .any(|c| c["event"] == "stdin_eof" && c["pid"] == pids[0]));
    assert!(!calls
        .iter()
        .any(|c| c["event"] == "stdin_eof" && c["pid"] == pids[1]));
    fixture.shutdown().await;
    let reopened = fixture.reopen();
    // Cold close preserves a binding. Retirement clears the other one locally.
    let before = fixture.methods();
    reopened
        .close_session(
            fixture.session.clone(),
            fixture.cursor(&fixture.session).await,
        )
        .await
        .unwrap();
    let other = AgentSessionContext {
        session_id: "session-2".into(),
        ..fixture.session.clone()
    };
    let other_cursor = fixture.cursor(&other).await;
    reopened.retire_session(other, other_cursor).await.unwrap();
    assert_eq!(fixture.methods(), before);
    finished(
        invoke(
            reopened.as_ref(),
            fixture.params("session-1", "resumed", "after restart"),
        )
        .await
        .1,
    );
    assert!(fixture
        .methods()
        .iter()
        .any(|method| method == "session/resume"));

    // Another process can clear the same home while this handle is idle.
    let peer = fixture.reopen();
    let cursor = fixture
        .journal
        .execution_state(&fixture.session)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    AgentHarness::clear_session(peer.as_ref(), fixture.session.clone(), cursor)
        .await
        .unwrap();
    shutdown_harness(peer.as_ref()).await;
    let before = fixture.methods().len();
    let mut next = fixture.params("session-1", "after-clear", "new conversation");
    next.context.history_cursor = Some(
        fixture
            .journal
            .execution_state(&fixture.session)
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    finished(invoke(reopened.as_ref(), next).await.1);
    assert_eq!(
        fixture.methods()[before..]
            .iter()
            .filter(|m| *m == "session/new")
            .count(),
        1
    );
    shutdown_harness(reopened.as_ref()).await;
}

#[tokio::test]
async fn disconnected_session_resumes_without_restarting_its_neighbor() {
    let fixture = Fixture::new().await;
    fixture.run_ok("session-1", "first", "fast").await;
    fixture.run_ok("session-2", "second", "fast").await;
    let failure = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-1", "lost", "disconnect"),
    )
    .await
    .1;
    assert!(matches!(
        failure,
        AgentRunSettlement::Finished { result: Err(_), .. }
    ));
    fixture.run_ok("session-2", "still-live", "fast").await;
    fixture.run_ok("session-1", "restored", "fast").await;
    let calls = fixture.requests();
    let prompts: Vec<_> = calls
        .iter()
        .filter(|c| c["method"] == "session/prompt")
        .collect();
    assert_eq!(prompts.len(), 5);
    assert_eq!(prompts[0]["pid"], prompts[2]["pid"]);
    assert_eq!(prompts[1]["pid"], prompts[3]["pid"]);
    assert_ne!(prompts[0]["pid"], prompts[4]["pid"]);
    assert_eq!(
        prompts[0]["params"]["sessionId"],
        prompts[4]["params"]["sessionId"]
    );
    assert_eq!(fixture.method_count("session/new"), 2);
    assert_eq!(fixture.method_count("session/resume"), 1);
    fixture.shutdown().await;
}

#[tokio::test]
async fn crashed_process_does_not_fail_subsequent_session_cleanup() {
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    for operation in ["close", "clear", "retire", "shutdown"] {
        let params = fixture.params(operation, operation, "crash");
        let session = params.context.session.clone();
        let failure = invoke(harness, params).await.1;
        assert!(matches!(
            failure,
            AgentRunSettlement::Finished { result: Err(_), .. }
        ));
        let cursor = fixture.cursor(&session).await;
        match operation {
            "close" => harness
                .close_session(session.clone(), cursor)
                .await
                .unwrap(),
            "clear" => harness
                .clear_session(session.clone(), cursor)
                .await
                .unwrap(),
            "retire" => harness
                .retire_session(session.clone(), cursor)
                .await
                .unwrap(),
            "shutdown" => fixture.shutdown().await,
            _ => unreachable!(),
        }
        let binding = fixture
            .journal
            .load_native_binding(talos_store::NativeBindingKey {
                provider_id: "fixture",
                provider_kind: session.provider_kind,
                workspace_id: &session.workspace.workspace_id,
                user_id: &session.workspace.user_id,
                bound_agent_id: session.bound_agent_id.as_deref(),
                session_id: &session.session_id,
            })
            .await
            .unwrap();
        assert_eq!(binding.is_some(), matches!(operation, "close" | "shutdown"));
    }
    assert_eq!(fixture.method_count("initialize"), 4);
    assert_eq!(fixture.method_count("session/close"), 0);
}

#[tokio::test]
async fn unacknowledged_foreground_interrupt_blocks_new_turns_without_stopping_background_work() {
    let fixture = Fixture::new().await;
    fixture.run_ok("session-1", "start", "background").await;
    interrupt_foreground(&fixture, /* acknowledge */ false).await;
    assert_background_jobs(&fixture).await;

    // A late idle notification cannot confirm cleanup of the force-aborted task.
    fixture.signal("finish-cancel").await;
    assert_background_jobs(&fixture).await;
    let next = fixture
        .harness
        .start(fixture.params("session-1", "blocked", "fast"))
        .await;
    assert!(matches!(next, Err(error) if error.is_code(ErrorCode::RunCleanupUnconfirmed)));
    assert_eq!(fixture.method_count("session/prompt"), 2);
    assert_eq!(fixture.method_count("terminal/cancel"), 0);
    assert_eq!(fixture.method_count("tool_call/cancel"), 0);

    // Shutdown must also stop a live sibling and reap an independent idle process.
    fixture.run_ok("session-2", "sibling", "fast").await;
    let params = fixture.params("session-3", "active-sibling", "cancel");
    let mut sibling = fixture.harness.start(params).await.unwrap();
    sibling.admission.permit.consume().await.unwrap();
    wait_block_started(&mut sibling.events, "sibling prompt started").await;
    assert!(fixture
        .harness
        .stop_execution(Duration::from_secs(5))
        .await
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        drain_finished(sibling.events, sibling.settlement),
    )
    .await
    .expect("stop_execution must cancel the live sibling")
    .unwrap_err();
    assert!(error.is_code(ErrorCode::Cancelled));
    assert_eq!(fixture.method_count("session/close"), 0);
    assert!(!fixture
        .requests()
        .iter()
        .any(|call| call["event"] == "stdin_eof"));
    assert!(fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap_err()
        .is_code(ErrorCode::RunCleanupUnconfirmed));
    let calls = fixture.requests();
    let pids: Vec<_> = calls
        .iter()
        .filter(|call| call["method"] == "session/new")
        .map(|call| &call["pid"])
        .collect();
    assert_eq!(pids.len(), 3);
    assert_ne!(pids[0], pids[1]);
    assert_ne!(pids[0], pids[2]);
    assert_ne!(pids[1], pids[2]);
    for pid in pids {
        assert!(calls
            .iter()
            .any(|call| call["method"] == "session/close" && &call["pid"] == pid));
        assert!(calls
            .iter()
            .any(|call| call["event"] == "stdin_eof" && &call["pid"] == pid));
    }
}
