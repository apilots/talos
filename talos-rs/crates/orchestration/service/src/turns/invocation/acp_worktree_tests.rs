use crate::computer::host::tests::UnusedFiles;
use crate::computer::{ExecutionManagement, ExecutionRuntime, SessionResources};
use crate::test_support::service_fixture::{
    configured_test_config, request_source, start_turn_request,
};
use crate::workspace::WorktreeService;
use crate::{Actor, TalosService, TimelineEventService};
use futures_util::StreamExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use talos_auth::{AuthService, RequestIdentity, UserDto, UserService};
use talos_config::{Config, TalosPaths};
use talos_error::{ErrorCode, SessionOwnerKind, TalosResult};
use talos_storage::SqliteStorage;
use talos_store::node::{NodeStore, SqliteNodeStore};
use talos_store::project::SqliteProjectStore;
use talos_store::session::{SessionStore, SqliteSessionStore};
use talos_tools::ToolDispatchOutcome;
use talos_types::{
    AgentProviderKind, GitPlacement, GitWorktreeRequest, OptionalCurrentDirectoryPatch,
    SessionPatch, WorktreeCommand, WorktreeRequest,
};

struct TestAuth;

#[async_trait::async_trait]
impl AuthService for TestAuth {
    async fn logout(&self, _actor: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, token: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity {
            user_id: token.to_string(),
            username: None,
            role: talos_auth::UserRole::User,
            user_type: Default::default(),
            auth_disabled: false,
            access_token: Some(token.to_string()),
        })
    }
}

#[async_trait::async_trait]
impl UserService for TestAuth {
    async fn get_current_user(&self, actor: &RequestIdentity) -> TalosResult<UserDto> {
        Ok(UserDto {
            user_id: actor.user_id.clone(),
            username: actor.user_id.clone(),
            email: None,
            role: actor.role,
            r#type: talos_auth::UserType::Free,
            disabled: false,
            created_at: 0,
            updated_at: 0,
        })
    }
}

fn init_repo_and_worktrees(root: &Path) -> (PathBuf, PathBuf, PathBuf) {
    let repo = root.join("repo");
    let wt1 = root.join("wt-1");
    let wt2 = root.join("wt-2");
    std::fs::create_dir_all(&repo).unwrap();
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
            .current_dir(&repo)
            .args(args)
            .status()
            .unwrap()
            .success());
    }
    for wt in [&wt1, &wt2] {
        assert!(std::process::Command::new("git")
            .current_dir(&repo)
            .args(["worktree", "add", "--detach"])
            .arg(wt)
            .status()
            .unwrap()
            .success());
    }
    (repo, wt1, wt2)
}

fn install_mock_codex_bin(bin_dir: &Path, spawn_log: &Path, acp_log: &Path) {
    use std::os::unix::fs::PermissionsExt;

    std::fs::create_dir_all(bin_dir).unwrap();
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agent/provider-acp/tests/fixtures/agent.py");

    let codex_cli = bin_dir.join("codex");
    std::fs::write(&codex_cli, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&codex_cli, std::fs::Permissions::from_mode(0o755)).unwrap();

    let codex_acp = bin_dir.join("codex-acp");
    let wrapper = format!(
        "#!/bin/sh\necho spawned >> \"{}\"\nexec python3 \"{}\" \"{}\" \"$@\"\n",
        spawn_log.display(),
        script.display(),
        acp_log.display()
    );
    std::fs::write(&codex_acp, wrapper).unwrap();
    std::fs::set_permissions(&codex_acp, std::fs::Permissions::from_mode(0o755)).unwrap();
}

fn spawn_count(spawn_log: &Path) -> usize {
    std::fs::read_to_string(spawn_log)
        .map(|s| s.lines().count())
        .unwrap_or(0)
}

fn talos_branches(repo: &Path) -> Vec<String> {
    let output = std::process::Command::new("git")
        .current_dir(repo)
        .args(["for-each-ref", "--format=%(refname)", "refs/heads/talos"])
        .output()
        .unwrap();
    assert!(output.status.success());
    let mut lines: Vec<String> = String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    lines.sort();
    lines
}

fn dir_entries(path: &Path) -> Vec<String> {
    let Ok(read_dir) = std::fs::read_dir(path) else {
        return Vec::new();
    };
    let mut names: Vec<String> = read_dir
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[derive(Debug, PartialEq, Eq)]
struct StateSnapshot {
    worktree_bindings: Vec<(String, String)>,
    worktree_operations: Vec<(String, String, String)>,
    execution_events: i64,
    native_bindings: Vec<(String, String)>,
    session_settings: Option<Option<String>>,
    branches: Vec<String>,
    worktree_dirs: Vec<String>,
}

async fn snapshot_state(
    storage: &SqliteStorage,
    repo: &Path,
    home: &Path,
    session_id: &str,
) -> StateSnapshot {
    let worktree_bindings = sqlx::query_as::<_, (String, String)>(
        "SELECT session_id, checkout_root FROM worktree_bindings ORDER BY session_id",
    )
    .fetch_all(storage.pool())
    .await
    .unwrap();
    let worktree_operations = sqlx::query_as::<_, (String, String, String)>(
        "SELECT session_id, operation_id, notice_json FROM worktree_operations ORDER BY session_id, operation_id",
    )
    .fetch_all(storage.pool())
    .await
    .unwrap();
    let execution_events =
        sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM execution_events WHERE session_id = ?")
            .bind(session_id)
            .fetch_one(storage.pool())
            .await
            .unwrap();
    let native_bindings = sqlx::query_as::<_, (String, String)>(
        "SELECT session_id, binding_json FROM native_session_bindings ORDER BY session_id",
    )
    .fetch_all(storage.pool())
    .await
    .unwrap();
    let session_settings = sqlx::query_scalar::<_, Option<String>>(
        "SELECT settings FROM sessions WHERE session_key = ?",
    )
    .bind(session_id)
    .fetch_optional(storage.pool())
    .await
    .unwrap();
    let mut worktree_dirs = dir_entries(&home.join("worktrees"));
    worktree_dirs.extend(
        dir_entries(&home.join("worktrees/repo"))
            .into_iter()
            .map(|n| format!("repo/{n}")),
    );
    StateSnapshot {
        worktree_bindings,
        worktree_operations,
        execution_events,
        native_bindings,
        session_settings,
        branches: talos_branches(repo),
        worktree_dirs,
    }
}

async fn build_service_from_caps(
    storage: Arc<SqliteStorage>,
    config: &Config,
    caps: crate::ExecutionCapabilities,
) -> (TalosService, Arc<SqliteSessionStore>) {
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage.clone()).await.unwrap());
    let nodes = Arc::new(SqliteNodeStore::new(&storage));
    nodes
        .upsert_local(talos_types::NodeStatus::Enabled, 1)
        .await
        .unwrap();
    let auth = Arc::new(TestAuth);
    let events = Arc::new(TimelineEventService::new(sessions.clone()));
    let service = TalosService::with_execution_capabilities(
        crate::NodeAccess::local(nodes, Default::default()),
        sessions.clone(),
        projects,
        events,
        config.clone(),
        auth.clone(),
        auth,
        caps,
    );
    (service, sessions)
}

async fn run_direct_create(
    worktrees: &WorktreeService,
    user: &str,
    session_id: &str,
    op_id: &str,
    directory: Option<PathBuf>,
    branch_name: Option<&str>,
) -> TalosResult<talos_types::WorktreeResult> {
    let mut stream = worktrees.execute(
        user.into(),
        WorktreeRequest {
            session_id: session_id.into(),
            operation_id: op_id.into(),
            directory,
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: branch_name.map(str::to_owned),
                    base_ref: None,
                },
            },
            caller: None,
            turn_text: vec!["fix worktree test".into()],
        },
    );
    while let Some(item) = stream.next().await {
        if let talos_types::WorktreeUpdate::Completed(result) = item? {
            return Ok(result);
        }
    }
    panic!("worktree stream ended without result");
}

async fn wait_for_idle_turn(
    service: &TalosService,
    storage: &SqliteStorage,
    session_id: &str,
    turn_id: &str,
) {
    let deadline = tokio::time::Instant::now() + std::time::Duration::from_secs(15);
    loop {
        let settled: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM execution_events WHERE session_id = ? AND turn_id = ? AND settlement_json IS NOT NULL",
        )
        .bind(session_id)
        .bind(turn_id)
        .fetch_one(storage.pool())
        .await
        .unwrap();
        if settled > 0 && !service.turns().session_gate().is_reserved(session_id) {
            break;
        }
        if tokio::time::Instant::now() >= deadline {
            let kinds: Vec<String> =
                sqlx::query_scalar("SELECT event_kind FROM execution_events WHERE session_id = ?")
                    .bind(session_id)
                    .fetch_all(storage.pool())
                    .await
                    .unwrap();
            let reserved = service.turns().session_gate().is_reserved(session_id);
            panic!(
                "timed out waiting for turn {turn_id} on {session_id}: settled={settled} reserved={reserved} kinds={kinds:?}"
            );
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
}

#[tokio::test]
async fn r01_runtime_and_management_enforce_worktree_and_directory_immutability_across_lifecycle() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let home = root.join("home");
    let (repo, wt1, wt2) = init_repo_and_worktrees(&root);
    let wt1_link = root.join("wt-1-link");
    std::os::unix::fs::symlink(&wt1, &wt1_link).unwrap();
    let bin_dir = root.join("bin");
    let spawn_log = root.join("spawn.log");
    let acp_log = root.join("acp/codex.jsonl");
    std::fs::create_dir_all(acp_log.parent().unwrap()).unwrap();
    install_mock_codex_bin(&bin_dir, &spawn_log, &acp_log);

    let mut config =
        configured_test_config().with_runtime_paths(TalosPaths::from_home(home.clone()));
    config
        .agent
        .kernel
        .tools
        .environment
        .path_prepend
        .push(bin_dir.clone());
    config.apply_derived_paths();
    let actor = Actor::regular("alice");
    let peer_id = uuid::Uuid::new_v4().to_string();

    // 1. Live ExecutionRuntime::build
    let runtime = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();
    runtime.use_local_resources(|_| {
        Box::pin(std::future::ready(Ok(SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        })))
    });
    let host = runtime.start(SessionOwnerKind::Server).await.unwrap();
    let storage = Arc::new(
        SqliteStorage::new(config.talos_paths().sqlite_db.to_str().unwrap())
            .await
            .unwrap(),
    );
    let (service, sessions) = build_service_from_caps(
        storage.clone(),
        &config,
        runtime.execution_capabilities(&host, &peer_id).unwrap(),
    )
    .await;
    service.set_session_owner(host.session_owner());

    let codex_selection = talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
        provider: "codex".into(),
        id: "opaque-small".into(),
    });
    let kernel_selection = talos_types::ModelSelection::without_reasoning(talos_types::ModelRef {
        provider: "anthropic".into(),
        id: "test-model".into(),
    });

    // (a) Kernel session: create, bind, rebind, unbind, patch directory, and in-Turn WorktreeTool.
    let mut kernel_rec = crate::test_support::test_session_record("kernel-s");
    kernel_rec.user_id = "alice".into();
    kernel_rec.provider_kind = AgentProviderKind::Kernel;
    kernel_rec.conf.model_selection = Some(kernel_selection.clone());
    kernel_rec.current_directory = Some(repo.clone());
    sessions.insert_session_record(&kernel_rec).await.unwrap();

    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "kernel-s".into(),
                checkout: wt1.clone(),
            },
        )
        .await
        .unwrap();
    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "kernel-s".into(),
                checkout: wt2.clone(),
            },
        )
        .await
        .unwrap();
    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "kernel-s".into(),
            },
        )
        .await
        .unwrap();
    let kernel_patched = service
        .patch_session(
            &actor,
            "kernel-s",
            SessionPatch {
                current_directory: Some(OptionalCurrentDirectoryPatch::Set { path: wt1.clone() }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(kernel_patched.current_directory.as_ref(), Some(&wt1));

    // Preserve Kernel's active Turn invoking WorktreeTool (`caller: Some(trusted_caller)`).
    let mut kernel_ctx = agent_protocol::AgentSessionContext::from_saved_ids(
        AgentProviderKind::Kernel,
        None,
        "kernel-in-turn".into(),
        "default".into(),
        "alice".into(),
    );
    kernel_ctx.workspace.root = repo.clone();
    crate::turns::history::tests::admit_turn(&runtime.execution_store(), &kernel_ctx, 0, 10, false)
        .await;
    let registry = runtime.tool_registry();
    let base_ctx = || {
        registry
            .build_context("kernel-in-turn", "alice", None)
            .with_turn_id("turn-0")
            .with_provider_kind(AgentProviderKind::Kernel)
            .with_project_root(&repo)
    };
    let search_inv = registry
        .build_function_invocation(
            "wt-search",
            "ToolSearch",
            serde_json::json!({"query": "worktree"}),
        )
        .unwrap();
    let _ = registry
        .execute_invocation_with_context(search_inv, base_ctx())
        .await
        .unwrap();
    let tool_inv = registry
        .build_function_invocation(
            "wt-tool-1",
            "worktree",
            serde_json::json!({"action": "create", "branchName": "kernel-in-turn"}),
        )
        .unwrap();
    let ToolDispatchOutcome::Executed { payload } = registry
        .execute_invocation_with_context(tool_inv, base_ctx())
        .await
        .unwrap()
    else {
        panic!("expected in-turn WorktreeTool execution to succeed for Kernel");
    };
    let created_kernel_wt = PathBuf::from(
        payload.structured_content().unwrap()["binding"]["checkoutRoot"]
            .as_str()
            .unwrap(),
    );
    assert!(created_kernel_wt.starts_with(home.join("worktrees/repo")));
    // Also verify in-turn WorktreeTool bind & remove work on the active Kernel Turn.
    let wt_extra = root.join("wt-kernel-bind");
    assert!(std::process::Command::new("git")
        .current_dir(&repo)
        .args(["worktree", "add", "--detach"])
        .arg(&wt_extra)
        .status()
        .unwrap()
        .success());
    let bind_inv = registry
        .build_function_invocation(
            "wt-tool-2",
            "worktree",
            serde_json::json!({"action": "bind", "checkout": wt_extra}),
        )
        .unwrap();
    assert!(matches!(
        registry
            .execute_invocation_with_context(bind_inv, base_ctx())
            .await
            .unwrap(),
        ToolDispatchOutcome::Executed { .. }
    ));
    let remove_inv = registry
        .build_function_invocation(
            "wt-tool-3",
            "worktree",
            serde_json::json!({"action": "remove", "checkout": created_kernel_wt, "deleteBranch": true}),
        )
        .unwrap();
    assert!(matches!(
        registry
            .execute_invocation_with_context(remove_inv, base_ctx())
            .await
            .unwrap(),
        ToolDispatchOutcome::Executed { .. }
    ));

    // (b) Unbound Codex session: worktree ops and directory patches succeed before binding,
    // including after clear_session where sessions.binding_json IS NOT NULL.
    let mut unbound_codex = crate::test_support::test_session_record("unbound-codex");
    unbound_codex.user_id = "alice".into();
    unbound_codex.provider_kind = AgentProviderKind::Codex;
    unbound_codex.conf.model_selection = Some(codex_selection.clone());
    unbound_codex.current_directory = Some(repo.clone());
    sessions
        .insert_session_record(&unbound_codex)
        .await
        .unwrap();

    // Run a Turn on unbound-codex then clear_session so binding_json IS NOT NULL while unbound.
    let mut clear_turn = start_turn_request("unbound-codex", "fast");
    clear_turn.provider_kind = Some(AgentProviderKind::Codex);
    clear_turn.model_selection = Some(codex_selection.clone());
    let turn_res = service
        .start_turn(&actor, request_source(), clear_turn, None)
        .await
        .unwrap();
    wait_for_idle_turn(&service, &storage, "unbound-codex", &turn_res.turn_id).await;
    service
        .clear_session(&actor, "unbound-codex")
        .await
        .unwrap();
    let has_scope: i64 = sqlx::query_scalar(
        "SELECT COUNT(*) FROM sessions WHERE session_key = 'unbound-codex' AND binding_json IS NOT NULL",
    )
    .fetch_one(storage.pool())
    .await
    .unwrap();
    assert_eq!(
        has_scope, 1,
        "cleared session keeps binding_json IS NOT NULL"
    );

    // Post-clear_session unbound Codex allows BindWorktree, Unbind, CreateWorktree, and directory patch!
    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "unbound-codex".into(),
                checkout: wt1.clone(),
            },
        )
        .await
        .unwrap();
    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "unbound-codex".into(),
            },
        )
        .await
        .unwrap();
    let direct_unbound = run_direct_create(
        &runtime.worktrees,
        "alice",
        "unbound-codex",
        "unbound-create-1",
        Some(repo.clone()),
        Some("unbound-branch"),
    )
    .await
    .unwrap();
    assert!(direct_unbound.binding.is_some());
    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "unbound-codex".into(),
            },
        )
        .await
        .unwrap();
    let patched_unbound = service
        .patch_session(
            &actor,
            "unbound-codex",
            SessionPatch {
                current_directory: Some(OptionalCurrentDirectoryPatch::Set { path: wt2.clone() }),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(patched_unbound.current_directory.as_ref(), Some(&wt2));

    // (c) Bound native Codex via StartTurnRequest.git_placement(CreateWorktree) + idempotent replay!
    let mut placed_codex = crate::test_support::test_session_record("placed-codex");
    placed_codex.user_id = "alice".into();
    placed_codex.provider_kind = AgentProviderKind::Codex;
    placed_codex.conf.model_selection = Some(codex_selection.clone());
    placed_codex.current_directory = Some(repo.clone());
    sessions.insert_session_record(&placed_codex).await.unwrap();

    let mut placed_turn = start_turn_request("placed-codex", "fast");
    placed_turn.provider_kind = Some(AgentProviderKind::Codex);
    placed_turn.model_selection = Some(codex_selection.clone());
    placed_turn.git_placement = Some(GitPlacement::CreateWorktree {
        branch_name: Some("codex-placed".into()),
        base_ref: None,
    });
    let placed_res = service
        .start_turn(
            &actor,
            request_source(),
            placed_turn.clone(),
            Some("idem-create-1".into()),
        )
        .await
        .unwrap();
    wait_for_idle_turn(&service, &storage, "placed-codex", &placed_res.turn_id).await;
    let placed_checkout = service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Status {
                session_id: "placed-codex".into(),
            },
        )
        .await
        .unwrap()
        .checkout
        .unwrap();
    assert_eq!(placed_checkout, home.join("worktrees/repo/codex-placed"));

    // Idempotent replay of StartTurnRequest.git_placement succeeds even now that placed-codex is bound!
    let placed_replay = service
        .start_turn(
            &actor,
            request_source(),
            placed_turn,
            Some("idem-create-1".into()),
        )
        .await
        .unwrap();
    assert_eq!(placed_replay, placed_res);

    // Idempotent replay of direct CreateWorktree operation_id also succeeds when binding.cwd == placed_checkout!
    let direct_replay = run_direct_create(
        &runtime.worktrees,
        "alice",
        "placed-codex",
        &placed_res.turn_id,
        Some(repo.clone()),
        Some("codex-placed"),
    )
    .await
    .unwrap();
    assert_eq!(
        direct_replay.binding.unwrap().checkout_root,
        placed_checkout
    );

    // Bound native Codex session: current_directory = repo, bound to wt1 via Rebind before Turn.
    let mut bound_codex = crate::test_support::test_session_record("bound-codex");
    bound_codex.user_id = "alice".into();
    bound_codex.provider_kind = AgentProviderKind::Codex;
    bound_codex.conf.model_selection = Some(codex_selection.clone());
    bound_codex.current_directory = Some(repo.clone());
    sessions.insert_session_record(&bound_codex).await.unwrap();
    service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "bound-codex".into(),
                checkout: wt1.clone(),
            },
        )
        .await
        .unwrap();
    let mut bind_turn = start_turn_request("bound-codex", "fast");
    bind_turn.provider_kind = Some(AgentProviderKind::Codex);
    bind_turn.model_selection = Some(codex_selection.clone());
    let bind_turn_res = service
        .start_turn(&actor, request_source(), bind_turn, None)
        .await
        .unwrap();
    wait_for_idle_turn(&service, &storage, "bound-codex", &bind_turn_res.turn_id).await;

    // Also test StartTurnRequest.git_placement denial on bound-codex in live mode (zero side effects).
    let before_live = snapshot_state(&storage, &repo, &home, "bound-codex").await;
    let mut denied_turn = start_turn_request("bound-codex", "fast");
    denied_turn.provider_kind = Some(AgentProviderKind::Codex);
    denied_turn.model_selection = Some(codex_selection.clone());
    denied_turn.git_placement = Some(GitPlacement::CreateWorktree {
        branch_name: Some("must-not-exist".into()),
        base_ref: None,
    });
    assert!(service
        .start_turn(&actor, request_source(), denied_turn, None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert_eq!(
        snapshot_state(&storage, &repo, &home, "bound-codex").await,
        before_live
    );

    // Shut down live ExecutionRuntime so ACP process and exclusive execution.lock are released!
    host.shutdown().await.unwrap();
    runtime.shutdown().await.unwrap();
    drop(registry);
    drop(service);
    drop(host);
    drop(runtime);

    // Reusable assertion closure checking bound-codex (offline, 0 process spawns, 0 side effects)
    // and unbound-codex / kernel-s across both ExecutionManagement::open and restarted ExecutionRuntime::build.
    let spawns_before_offline = spawn_count(&spawn_log);

    let assert_bound_codex_matrix = |svc: TalosService, wt_svc: Arc<WorktreeService>| {
        let actor = actor.clone();
        let storage = storage.clone();
        let repo = repo.clone();
        let home = home.clone();
        let wt1 = wt1.clone();
        let wt1_link = wt1_link.clone();
        let wt2 = wt2.clone();
        async move {
            // Allowed: BindWorktree with same canonical checkout and symlink alias (0 spawns).
            svc.manage_git_worktree(
                &actor,
                GitWorktreeRequest::Rebind {
                    session_id: "bound-codex".into(),
                    checkout: wt1.clone(),
                },
            )
            .await
            .unwrap();
            svc.manage_git_worktree(
                &actor,
                GitWorktreeRequest::Rebind {
                    session_id: "bound-codex".into(),
                    checkout: wt1_link.clone(),
                },
            )
            .await
            .unwrap();
            // Allowed: same-directory & symlink-alias patch_session (0 spawns), then restore repo for Unbind check.
            svc.patch_session(
                &actor,
                "bound-codex",
                SessionPatch {
                    current_directory: Some(OptionalCurrentDirectoryPatch::Set {
                        path: wt1_link.clone(),
                    }),
                    ..Default::default()
                },
            )
            .await
            .unwrap();
            let before_wt1 = snapshot_state(&storage, &repo, &home, "bound-codex").await;
            // Denied: patch_session(current_directory: Set(wt2) and Clear) when bound to wt1.
            assert!(svc
                .patch_session(
                    &actor,
                    "bound-codex",
                    SessionPatch {
                        current_directory: Some(OptionalCurrentDirectoryPatch::Set {
                            path: wt2.clone(),
                        }),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err()
                .is_code(ErrorCode::Conflict));
            assert!(svc
                .patch_session(
                    &actor,
                    "bound-codex",
                    SessionPatch {
                        current_directory: Some(OptionalCurrentDirectoryPatch::Clear),
                        ..Default::default()
                    },
                )
                .await
                .unwrap_err()
                .is_code(ErrorCode::Conflict));
            assert_eq!(
                snapshot_state(&storage, &repo, &home, "bound-codex").await,
                before_wt1
            );

            // Denied: Unbind on placed-codex (current_directory = repo != placed_checkout).
            let before_placed = snapshot_state(&storage, &repo, &home, "placed-codex").await;
            assert!(svc
                .manage_git_worktree(
                    &actor,
                    GitWorktreeRequest::Unbind {
                        session_id: "placed-codex".into(),
                    },
                )
                .await
                .unwrap_err()
                .is_code(ErrorCode::Conflict));
            assert_eq!(
                snapshot_state(&storage, &repo, &home, "placed-codex").await,
                before_placed
            );

            let before = snapshot_state(&storage, &repo, &home, "bound-codex").await;

            // Denied: BindWorktree to different checkout (wt2).
            assert!(svc
                .manage_git_worktree(
                    &actor,
                    GitWorktreeRequest::Rebind {
                        session_id: "bound-codex".into(),
                        checkout: wt2.clone(),
                    },
                )
                .await
                .unwrap_err()
                .is_code(ErrorCode::Conflict));

            // Denied: direct CreateWorktree (also exercises suggest_branch / preview_checkout).
            assert!(run_direct_create(
                &wt_svc,
                "alice",
                "bound-codex",
                &uuid::Uuid::new_v4().to_string(),
                Some(repo.clone()),
                None,
            )
            .await
            .unwrap_err()
            .is_code(ErrorCode::Conflict));

            assert_eq!(
                snapshot_state(&storage, &repo, &home, "bound-codex").await,
                before
            );
        }
    };

    // 2. Management ExecutionManagement::open (offline ACP)
    let mgmt = ExecutionManagement::open(&config, peer_id.clone())
        .await
        .unwrap()
        .unwrap();
    let (mgmt_service, _) =
        build_service_from_caps(storage.clone(), &config, mgmt.execution_capabilities()).await;
    assert_bound_codex_matrix(mgmt_service.clone(), mgmt.worktrees.clone()).await;
    // Unbound Codex & Kernel remain mutable in management mode.
    mgmt_service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "unbound-codex".into(),
                checkout: wt2.clone(),
            },
        )
        .await
        .unwrap();
    mgmt_service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Unbind {
                session_id: "unbound-codex".into(),
            },
        )
        .await
        .unwrap();
    assert_eq!(
        spawn_count(&spawn_log),
        spawns_before_offline,
        "management mode must spawn zero external processes"
    );
    drop(mgmt_service);
    drop(mgmt);

    // 3. Restarted live ExecutionRuntime::build (reopened after shutdown)
    let restarted = ExecutionRuntime::build(
        config.clone(),
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();
    restarted.use_local_resources(|_| {
        Box::pin(std::future::ready(Ok(SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        })))
    });
    let restarted_host = restarted.start(SessionOwnerKind::Server).await.unwrap();
    let (restarted_service, _) = build_service_from_caps(
        storage.clone(),
        &config,
        restarted
            .execution_capabilities(&restarted_host, &peer_id)
            .unwrap(),
    )
    .await;
    restarted_service.set_session_owner(restarted_host.session_owner());

    assert_bound_codex_matrix(restarted_service.clone(), restarted.worktrees.clone()).await;
    assert_eq!(
        spawn_count(&spawn_log),
        spawns_before_offline,
        "restarted runtime checks must spawn zero external processes"
    );

    // Concurrency exclusion: while a SessionGate turn reservation is active on kernel-s,
    // mutating manage_git_worktree, patch_session(current_directory), and competing StartTurnRequest fail with ActiveTurnRunning,
    // while read-only Status/List succeed.
    let gate_ctx = agent_protocol::AgentSessionContext::from_saved_ids(
        AgentProviderKind::Kernel,
        None,
        "kernel-s".into(),
        "default".into(),
        "alice".into(),
    );
    let _active_turn = restarted_service
        .turns()
        .session_gate()
        .reserve_turn_ingress(
            &talos_agent_api::AgentTurnRef::new("kernel-s", "busy-turn"),
            crate::turns::session_gate::RunAdmission::NewTurn,
        )
        .unwrap();
    assert!(restarted_service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Status {
                session_id: "kernel-s".into(),
            },
        )
        .await
        .is_ok());
    assert!(restarted_service
        .manage_git_worktree(
            &actor,
            GitWorktreeRequest::Rebind {
                session_id: "kernel-s".into(),
                checkout: wt2.clone(),
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    assert!(restarted_service
        .patch_session(
            &actor,
            "kernel-s",
            SessionPatch {
                current_directory: Some(OptionalCurrentDirectoryPatch::Set { path: wt2.clone() }),
                ..Default::default()
            },
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    let mut competing = start_turn_request("kernel-s", "competing");
    competing.current_directory = Some(wt2.clone());
    competing.git_placement = Some(GitPlacement::CreateWorktree {
        branch_name: Some("should-not-create".into()),
        base_ref: None,
    });
    assert!(restarted_service
        .start_turn(&actor, request_source(), competing, None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    let _ = gate_ctx;

    drop(_active_turn);
    restarted_host.shutdown().await.unwrap();
    restarted.shutdown().await.unwrap();
}
