use crate::assembly::runtime_tests::{
    configured_test_config, init_git_worktrees, service_from_caps, start_turn_request, UnusedFiles,
};
use crate::assembly::{ExecutionHost, ExecutionManagement, ExecutionRuntime, SessionResources};
use futures_util::StreamExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use talos_config::TalosPaths;
use talos_error::{ErrorCode, SessionOwnerKind, TalosResult};
use talos_service::workspace::WorktreeService;
use talos_service::{Actor, ServiceResult, TalosService};
use talos_storage::SqliteStorage;
use talos_store::session::{SessionStore, SqliteSessionStore};

use talos_types::talos::SessionSource;
use talos_types::{
    AgentProviderKind, GitPlacement, GitWorktreeRequest, ModelRef, ModelSelection,
    OptionalCurrentDirectoryPatch, SessionPatch, StartTurnResponse, TalosConfig, WorktreeCommand,
    WorktreeRequest,
};

fn git_out(dir: &Path, args: &[&str]) -> String {
    let out = std::process::Command::new("git")
        .current_dir(dir)
        .args(args)
        .output()
        .unwrap();
    assert!(out.status.success(), "git {args:?} failed");
    String::from_utf8(out.stdout).unwrap()
}

struct Env {
    _temp: tempfile::TempDir,
    home: PathBuf,
    repo: PathBuf,
    wt1: PathBuf,
    wt2: PathBuf,
    wt1_link: PathBuf,
    spawn_log: PathBuf,
    acp_log: PathBuf,
    config: TalosConfig,
    peer_id: String,
    storage: Arc<SqliteStorage>,
}

impl Env {
    async fn new() -> Self {
        use std::os::unix::fs::PermissionsExt;
        let temp = tempfile::tempdir().unwrap();
        let root = temp.path().canonicalize().unwrap();
        let home = root.join("home");
        let (repo, mut wts) = init_git_worktrees(&root, &["wt-1", "wt-2"]);
        let (wt1, wt2) = (wts.remove(0), wts.remove(0));
        let wt1_link = root.join("wt-1-link");
        std::os::unix::fs::symlink(&wt1, &wt1_link).unwrap();
        let (bin_dir, spawn_log, acp_log) = (
            root.join("bin"),
            root.join("spawn.log"),
            root.join("acp/codex.jsonl"),
        );
        std::fs::create_dir_all(&bin_dir).unwrap();
        std::fs::create_dir_all(acp_log.parent().unwrap()).unwrap();
        let script = Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../../agent/provider-acp/tests/fixtures/agent.py");
        for (name, body) in [
            ("codex", "#!/bin/sh\nexit 0\n".to_string()),
            (
                "codex-acp",
                format!(
                    "#!/bin/sh\necho spawned >> \"{}\"\nexec python3 \"{}\" \"{}\" \"$@\"\n",
                    spawn_log.display(),
                    script.display(),
                    acp_log.display()
                ),
            ),
        ] {
            let p = bin_dir.join(name);
            std::fs::write(&p, body).unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        let mut config =
            configured_test_config().with_runtime_paths(TalosPaths::from_home(home.clone()));
        config
            .agent
            .kernel
            .tools
            .environment
            .path_prepend
            .push(bin_dir);
        config.apply_derived_paths();
        let storage = Arc::new(
            SqliteStorage::new(config.talos_paths().sqlite_db.to_str().unwrap())
                .await
                .unwrap(),
        );
        Self {
            _temp: temp,
            home,
            repo,
            wt1,
            wt2,
            wt1_link,
            spawn_log,
            acp_log,
            config,
            peer_id: uuid::Uuid::new_v4().to_string(),
            storage,
        }
    }

    fn native_sessions_for(&self, method: &str) -> Vec<String> {
        std::fs::read_to_string(&self.acp_log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
            .filter(|request| request["method"] == method)
            .map(|request| request["params"]["sessionId"].as_str().unwrap().to_owned())
            .collect()
    }

    fn spawns(&self) -> usize {
        std::fs::read_to_string(&self.spawn_log).map_or(0, |s| s.lines().count())
    }

    async fn open_live(
        &self,
    ) -> (
        ExecutionRuntime,
        Arc<ExecutionHost>,
        TalosService,
        Arc<SqliteSessionStore>,
    ) {
        let res = || SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        };
        let rt = ExecutionRuntime::build(self.config.clone(), res())
            .await
            .unwrap();
        rt.use_local_resources(move |_| Box::pin(std::future::ready(Ok(res()))));
        let host = rt.start(SessionOwnerKind::Server).await.unwrap();
        let (svc, sessions) = service_from_caps(
            self.storage.clone(),
            &self.config,
            rt.execution_capabilities(&host, &self.peer_id).unwrap(),
        )
        .await;
        svc.set_session_owner(host.session_owner());
        (rt, host, svc, sessions)
    }

    async fn snap(
        &self,
        sid: &str,
    ) -> (
        Vec<(String, String)>,
        Vec<(String, String, String)>,
        i64,
        Vec<(String, String)>,
        Option<Option<String>>,
        Vec<(String, String)>,
        Vec<(i64, String)>,
        Vec<String>,
        Vec<String>,
    ) {
        let pool = self.storage.pool();
        let ls = |p: PathBuf, pfx: &str| {
            std::fs::read_dir(p)
                .into_iter()
                .flatten()
                .map(|e| format!("{pfx}{}", e.unwrap().file_name().to_string_lossy()))
                .collect::<Vec<_>>()
        };
        let mut dirs = ls(self.home.join("worktrees"), "");
        dirs.extend(ls(self.home.join("worktrees/repo"), "repo/"));
        dirs.sort();
        let mut branches: Vec<String> = git_out(
            &self.repo,
            &["for-each-ref", "--format=%(refname)", "refs/heads/talos"],
        )
        .lines()
        .map(str::to_owned)
        .collect();
        branches.sort();
        (
            sqlx::query_as("SELECT session_id, checkout_root FROM worktree_bindings ORDER BY session_id").fetch_all(pool).await.unwrap(),
            sqlx::query_as("SELECT session_id, operation_id, notice_json FROM worktree_operations ORDER BY session_id, operation_id").fetch_all(pool).await.unwrap(),
            sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE session_id = ?").bind(sid).fetch_one(pool).await.unwrap(),
            sqlx::query_as("SELECT session_id, binding_json FROM native_session_bindings ORDER BY session_id").fetch_all(pool).await.unwrap(),
            sqlx::query_scalar("SELECT settings FROM sessions WHERE session_key = ?").bind(sid).fetch_optional(pool).await.unwrap(),
            sqlx::query_as("SELECT input_id, request_json FROM turn_admissions WHERE session_id = ? ORDER BY input_id").bind(sid).fetch_all(pool).await.unwrap(),
            sqlx::query_as("SELECT event_seq, notice_json FROM timeline WHERE session_id = ? AND notice_json IS NOT NULL ORDER BY event_seq").bind(sid).fetch_all(pool).await.unwrap(),
            branches, dirs,
        )
    }

    async fn wait_idle(&self, svc: &TalosService, sid: &str, tid: &str) {
        tokio::time::timeout(std::time::Duration::from_secs(15), async {
            loop {
                let n: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM execution_events WHERE session_id = ? AND turn_id = ? AND settlement_json IS NOT NULL")
                    .bind(sid).bind(tid).fetch_one(self.storage.pool()).await.unwrap();
                if n > 0 && !talos_service::test_support::is_session_reserved(svc, sid) { break; }
                tokio::time::sleep(std::time::Duration::from_millis(25)).await;
            }
        }).await.expect("timed out waiting for idle turn");
    }
}

fn actor() -> Actor {
    Actor::regular("alice")
}

async fn seed(
    sessions: &SqliteSessionStore,
    id: &str,
    kind: AgentProviderKind,
    model: &ModelSelection,
    dir: &Path,
) {
    let mut rec = talos_store::test_support::test_session_record(id);
    (
        rec.user_id,
        rec.provider_kind,
        rec.conf.model_selection,
        rec.current_directory,
    ) = (
        "alice".into(),
        kind,
        Some(model.clone()),
        Some(dir.to_path_buf()),
    );
    sessions.insert_session_record(&rec).await.unwrap();
}

async fn wt(svc: &TalosService, req: GitWorktreeRequest) -> talos_types::GitWorktreeResponse {
    svc.manage_git_worktree(&actor(), req).await.unwrap()
}
async fn wt_err(svc: &TalosService, req: GitWorktreeRequest, code: ErrorCode) {
    assert!(svc
        .manage_git_worktree(&actor(), req)
        .await
        .unwrap_err()
        .is_code(code));
}
fn rebind(sid: &str, p: &Path) -> GitWorktreeRequest {
    GitWorktreeRequest::Rebind {
        session_id: sid.into(),
        checkout: p.to_owned(),
    }
}
fn unbind(sid: &str) -> GitWorktreeRequest {
    GitWorktreeRequest::Unbind {
        session_id: sid.into(),
    }
}

async fn patch_dir(
    svc: &TalosService,
    sid: &str,
    path: Option<&Path>,
) -> ServiceResult<talos_types::SessionInfo> {
    let dir = path.map_or(OptionalCurrentDirectoryPatch::Clear, |p| {
        OptionalCurrentDirectoryPatch::Set { path: p.to_owned() }
    });
    svc.patch_session(
        &actor(),
        sid,
        SessionPatch {
            current_directory: Some(dir),
            ..Default::default()
        },
    )
    .await
}

async fn start_codex(
    svc: &TalosService,
    sid: &str,
    sel: &ModelSelection,
    placement: Option<GitPlacement>,
    idem: Option<&str>,
) -> ServiceResult<StartTurnResponse> {
    let mut req = start_turn_request(sid, "fast");
    req.provider_kind = Some(AgentProviderKind::Codex);
    req.model_selection = Some(sel.clone());
    req.git_placement = placement;
    svc.start_turn(
        &actor(),
        SessionSource::http(),
        req,
        idem.map(str::to_owned),
    )
    .await
}

async fn direct_create(
    worktrees: &WorktreeService,
    sid: &str,
    op_id: &str,
    dir: &Path,
    branch: Option<&str>,
) -> TalosResult<talos_types::WorktreeResult> {
    let mut stream = worktrees.execute(
        "alice".into(),
        WorktreeRequest {
            session_id: sid.into(),
            operation_id: op_id.into(),
            directory: Some(dir.to_owned()),
            command: WorktreeCommand::Place {
                placement: GitPlacement::CreateWorktree {
                    branch_name: branch.map(str::to_owned),
                    base_ref: None,
                },
            },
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

async fn assert_bound_codex_matrix(e: &Env, svc: &TalosService, wt_svc: &WorktreeService) {
    wt(svc, rebind("bound-codex", &e.wt1)).await;
    wt(svc, rebind("bound-codex", &e.wt1_link)).await;
    patch_dir(svc, "bound-codex", Some(&e.wt1_link))
        .await
        .unwrap();
    let before_wt1 = e.snap("bound-codex").await;
    assert!(patch_dir(svc, "bound-codex", Some(&e.wt2))
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert!(patch_dir(svc, "bound-codex", None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert_eq!(e.snap("bound-codex").await, before_wt1);

    let before_placed = e.snap("placed-codex").await;
    wt_err(svc, unbind("placed-codex"), ErrorCode::Conflict).await;
    assert_eq!(e.snap("placed-codex").await, before_placed);

    let before = e.snap("bound-codex").await;
    wt_err(svc, rebind("bound-codex", &e.wt2), ErrorCode::Conflict).await;
    assert!(direct_create(
        wt_svc,
        "bound-codex",
        &uuid::Uuid::new_v4().to_string(),
        &e.repo,
        None
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::Conflict));
    assert_eq!(e.snap("bound-codex").await, before);
}

#[tokio::test]
async fn r01_runtime_and_management_enforce_worktree_and_directory_immutability_across_lifecycle() {
    let e = Env::new().await;
    let codex_sel = ModelSelection::without_reasoning(ModelRef {
        provider: "codex".into(),
        id: "opaque-small".into(),
    });
    let kernel_sel = ModelSelection::without_reasoning(ModelRef {
        provider: "anthropic".into(),
        id: "test-model".into(),
    });

    // 1. Live ExecutionRuntime::build
    let (rt, host, svc, sessions) = e.open_live().await;

    // (a) Kernel uses the same management surface as ACP.
    seed(
        &sessions,
        "kernel-s",
        AgentProviderKind::Kernel,
        &kernel_sel,
        &e.repo,
    )
    .await;
    wt(&svc, rebind("kernel-s", &e.wt1)).await;
    wt(&svc, rebind("kernel-s", &e.wt2)).await;
    wt(&svc, unbind("kernel-s")).await;
    assert_eq!(
        patch_dir(&svc, "kernel-s", Some(&e.wt1))
            .await
            .unwrap()
            .current_directory
            .as_ref(),
        Some(&e.wt1)
    );

    let created = wt(
        &svc,
        GitWorktreeRequest::Create {
            session_id: "kernel-s".into(),
            branch_name: Some("kernel-test".into()),
            base_ref: None,
        },
    )
    .await;
    assert!(created
        .checkout
        .unwrap()
        .starts_with(e.home.join("worktrees/repo")));
    wt(&svc, unbind("kernel-s")).await;

    // (b) Unbound Codex session: mutable before binding, including after clear_session.
    seed(
        &sessions,
        "unbound-codex",
        AgentProviderKind::Codex,
        &codex_sel,
        &e.repo,
    )
    .await;
    let clear_res = start_codex(&svc, "unbound-codex", &codex_sel, None, None)
        .await
        .unwrap();
    e.wait_idle(&svc, "unbound-codex", &clear_res.turn_id).await;
    svc.clear_session(&actor(), "unbound-codex").await.unwrap();
    assert_eq!(sqlx::query_scalar::<_, i64>("SELECT COUNT(*) FROM sessions WHERE session_key = 'unbound-codex' AND binding_json IS NOT NULL").fetch_one(e.storage.pool()).await.unwrap(), 1);
    wt(&svc, rebind("unbound-codex", &e.wt1)).await;
    wt(&svc, unbind("unbound-codex")).await;
    assert!(direct_create(
        &rt.worktrees,
        "unbound-codex",
        "unbound-create-1",
        &e.repo,
        Some("unbound-branch")
    )
    .await
    .unwrap()
    .binding
    .is_some());
    wt(&svc, unbind("unbound-codex")).await;
    assert_eq!(
        patch_dir(&svc, "unbound-codex", Some(&e.wt2))
            .await
            .unwrap()
            .current_directory
            .as_ref(),
        Some(&e.wt2)
    );

    // (c) Bound native Codex via StartTurnRequest.git_placement + idempotent replay.
    seed(
        &sessions,
        "placed-codex",
        AgentProviderKind::Codex,
        &codex_sel,
        &e.repo,
    )
    .await;
    let placement = GitPlacement::CreateWorktree {
        branch_name: Some("codex-placed".into()),
        base_ref: None,
    };
    let placed_res = start_codex(
        &svc,
        "placed-codex",
        &codex_sel,
        Some(placement.clone()),
        Some("idem-create-1"),
    )
    .await
    .unwrap();
    e.wait_idle(&svc, "placed-codex", &placed_res.turn_id).await;
    let placed_co = wt(
        &svc,
        GitWorktreeRequest::Status {
            session_id: "placed-codex".into(),
        },
    )
    .await
    .checkout
    .unwrap();
    assert_eq!(placed_co, e.home.join("worktrees/repo/codex-placed"));
    assert_eq!(
        start_codex(
            &svc,
            "placed-codex",
            &codex_sel,
            Some(placement),
            Some("idem-create-1")
        )
        .await
        .unwrap(),
        placed_res
    );
    assert_eq!(
        direct_create(
            &rt.worktrees,
            "placed-codex",
            &placed_res.turn_id,
            &e.repo,
            Some("codex-placed")
        )
        .await
        .unwrap()
        .binding
        .unwrap()
        .checkout_root,
        placed_co
    );

    // Bound native Codex via Rebind + live denial check.
    seed(
        &sessions,
        "bound-codex",
        AgentProviderKind::Codex,
        &codex_sel,
        &e.repo,
    )
    .await;
    wt(&svc, rebind("bound-codex", &e.wt1)).await;
    let bind_res = start_codex(&svc, "bound-codex", &codex_sel, None, None)
        .await
        .unwrap();
    e.wait_idle(&svc, "bound-codex", &bind_res.turn_id).await;
    let before_live = e.snap("bound-codex").await;
    assert!(start_codex(
        &svc,
        "bound-codex",
        &codex_sel,
        Some(GitPlacement::CreateWorktree {
            branch_name: Some("must-not-exist".into()),
            base_ref: None
        }),
        None
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::Conflict));
    assert_eq!(e.snap("bound-codex").await, before_live);

    let history_request = talos_types::SessionHistoryRequest {
        session_id: "placed-codex".into(),
        passive: false,
        cursor: None,
        sort: None,
        limit: Some(20),
    };
    let history = svc
        .get_session_history(&actor(), history_request.clone())
        .await
        .unwrap();
    assert!(!history.data.is_empty());
    let live_profile = svc.read_profile(&actor()).await.unwrap();
    host.shutdown().await.unwrap();
    // Keep the service and database alive: stopping the host alone must fence its readers.
    assert!(svc
        .get_active_turn(&actor(), "placed-codex")
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(svc
        .read_profile(&actor())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    assert!(svc
        .get_session_history(&actor(), history_request.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ServiceUnavailable));
    rt.shutdown().await.unwrap();
    drop((svc, host, rt));
    let spawns_before_offline = e.spawns();

    // 2. Management ExecutionManagement::open (offline ACP)
    let mgmt = ExecutionManagement::open(&e.config, e.peer_id.clone())
        .await
        .unwrap()
        .unwrap();
    let (mgmt_svc, _) =
        service_from_caps(e.storage.clone(), &e.config, mgmt.execution_capabilities()).await;
    // The management journal can replay authorized history without starting ACP.
    assert_eq!(
        mgmt_svc
            .get_session_history(&actor(), history_request.clone())
            .await
            .unwrap(),
        history
    );
    assert!(mgmt_svc
        .get_session_history(&Actor::regular("bob"), history_request)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    let profile = mgmt_svc.read_profile(&actor()).await.unwrap();
    assert_eq!(profile.session_count, live_profile.session_count);
    assert_eq!(profile.usage, live_profile.usage);
    assert_bound_codex_matrix(&e, &mgmt_svc, &mgmt.worktrees).await;
    wt(&mgmt_svc, rebind("unbound-codex", &e.wt2)).await;
    wt(&mgmt_svc, unbind("unbound-codex")).await;
    assert_eq!(e.spawns(), spawns_before_offline);
    drop((mgmt_svc, mgmt));

    // 3. Restarted live ExecutionRuntime::build + SessionGate concurrency exclusion on kernel-s.
    let (restarted, restarted_host, restarted_svc, _) = e.open_live().await;
    assert_bound_codex_matrix(&e, &restarted_svc, &restarted.worktrees).await;
    assert_eq!(e.spawns(), spawns_before_offline);

    let _active = talos_service::test_support::reserve_new_turn_ingress(
        &restarted_svc,
        &talos_agent_api::AgentTurnRef::new("kernel-s", "busy-turn"),
    )
    .unwrap();
    wt(
        &restarted_svc,
        GitWorktreeRequest::Status {
            session_id: "kernel-s".into(),
        },
    )
    .await;
    wt_err(
        &restarted_svc,
        rebind("kernel-s", &e.wt2),
        ErrorCode::ActiveTurnRunning,
    )
    .await;
    assert!(patch_dir(&restarted_svc, "kernel-s", Some(&e.wt2))
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));
    let mut competing = start_turn_request("kernel-s", "competing");
    competing.current_directory = Some(e.wt2.clone());
    competing.git_placement = Some(GitPlacement::CreateWorktree {
        branch_name: Some("should-not-create".into()),
        base_ref: None,
    });
    assert!(restarted_svc
        .start_turn(&actor(), SessionSource::http(), competing, None)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ActiveTurnRunning));

    drop(_active);
    restarted_host.shutdown().await.unwrap();
    restarted.shutdown().await.unwrap();
}

#[tokio::test]
async fn bound_acp_rejects_combined_model_and_checkout_change_without_partial_writes() {
    let e = Env::new().await;
    let sid = "combined-acp";
    let selection = |id: &str| ModelSelection {
        model_ref: ModelRef {
            provider: "codex".into(),
            id: id.into(),
        },
        agent_options: Some(Default::default()),
        reasoning_effort: None,
    };
    let original = selection("opaque-small");
    let proposed = selection("opaque-large");
    let (rt, host, svc, sessions) = e.open_live().await;
    seed(&sessions, sid, AgentProviderKind::Codex, &original, &e.repo).await;
    wt(&svc, rebind(sid, &e.wt1)).await;
    let first = start_codex(&svc, sid, &original, None, None).await.unwrap();
    e.wait_idle(&svc, sid, &first.turn_id).await;
    let before = e.snap(sid).await;
    let prompts = e.native_sessions_for("session/prompt");
    assert_eq!(prompts.len(), 1);
    for _ in 0..2 {
        let error = start_codex(
            &svc,
            sid,
            &proposed,
            Some(GitPlacement::BindWorktree {
                checkout: e.wt2.clone(),
            }),
            Some("combined-retry"),
        )
        .await
        .unwrap_err();
        assert!(error.is_code(ErrorCode::Conflict), "{error}");
        assert_eq!(e.snap(sid).await, before);
    }
    svc.close_session(&actor(), sid).await.unwrap();
    svc.close_session(&actor(), sid).await.unwrap();
    assert_eq!(e.snap(sid).await, before);
    assert_eq!(e.native_sessions_for("session/close"), prompts);
    host.shutdown().await.unwrap();
    rt.shutdown().await.unwrap();
    drop((svc, host, rt, sessions));

    let (rt, host, svc, sessions) = e.open_live().await;
    assert_eq!(e.snap(sid).await, before);
    // The same model change succeeds on the original native checkout.
    let next = start_codex(&svc, sid, &proposed, None, None).await.unwrap();
    e.wait_idle(&svc, sid, &next.turn_id).await;
    assert_eq!(e.native_sessions_for("session/resume"), prompts);
    assert_eq!(
        e.native_sessions_for("session/prompt"),
        [prompts[0].clone(), prompts[0].clone()]
    );
    assert_eq!(
        sessions
            .load_hydrated_session(sid)
            .await
            .unwrap()
            .unwrap()
            .conf
            .model_selection,
        Some(proposed)
    );
    assert_eq!(
        wt(
            &svc,
            GitWorktreeRequest::Status {
                session_id: sid.into()
            }
        )
        .await
        .checkout,
        Some(e.wt1.clone())
    );
    host.shutdown().await.unwrap();
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn worktree_switch_uses_each_latest_native_turn_and_fences_an_interrupted_fork() {
    let e = Env::new().await;
    let script = e.home.parent().unwrap().join("bin/codex-acp");
    let launcher = std::fs::read_to_string(&script).unwrap();
    std::fs::write(
        &script,
        launcher.replace("\"$@\"", "--worktree-fork \"$@\""),
    )
    .unwrap();
    let (rt, host, svc, sessions) = e.open_live().await;
    let sid = "move-codex";
    let mut model = ModelSelection::without_reasoning(ModelRef {
        provider: "codex".into(),
        id: "opaque-small".into(),
    });
    model.agent_options = Some(Default::default());
    seed(&sessions, sid, AgentProviderKind::Codex, &model, &e.repo).await;
    let binding = || async {
        let json: String = sqlx::query_scalar(
            "SELECT binding_json FROM native_session_bindings WHERE session_id=?",
        )
        .bind(sid)
        .fetch_one(e.storage.pool())
        .await
        .unwrap();
        agent_protocol::acp_binding::Binding::decode(&json).unwrap()
    };
    let first = start_codex(&svc, sid, &model, None, None).await.unwrap();
    e.wait_idle(&svc, sid, &first.turn_id).await;
    let a = binding().await;
    assert!(
        a.turn_ends.contains_key(&first.turn_id),
        "{:?}",
        a.turn_ends
    );
    assert_eq!(a.cwd, e.repo);
    wt(&svc, rebind(sid, &e.wt1)).await;
    let b = binding().await;
    assert_ne!(b.session_id, a.session_id);
    assert_eq!(b.cwd, e.wt1);
    wt(&svc, rebind(sid, &e.wt1_link)).await;
    let second = start_codex(&svc, sid, &model, None, None).await.unwrap();
    e.wait_idle(&svc, sid, &second.turn_id).await;
    wt(&svc, unbind(sid)).await;
    let back = binding().await;
    assert_eq!(back.cwd, e.repo);
    assert_ne!(back.session_id, a.session_id);
    assert_eq!(back.revision, 2);
    assert!(back.segments[0].turn_ends.contains_key(&first.turn_id));
    assert!(back.segments[1].turn_ends.contains_key(&second.turn_id));
    assert_eq!(
        e.native_sessions_for("session/fork"),
        [a.session_id.clone(), b.session_id.clone()]
    );
    let key = talos_store::NativeBindingKey {
        provider_id: "codex",
        provider_kind: AgentProviderKind::Codex,
        workspace_id: "default",
        user_id: "alice",
        bound_agent_id: None,
        session_id: sid,
    };
    assert!(rt
        .execution_store()
        .save_native_binding(key, &a.encode().unwrap())
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    assert_eq!(binding().await.session_id, back.session_id);

    // Simulate a lost response after the adapter has created the remote fork.
    std::fs::write(e.acp_log.with_extension("interrupt"), "").unwrap();
    assert!(svc
        .manage_git_worktree(&actor(), rebind(sid, &e.wt2))
        .await
        .is_err());
    assert_eq!(binding().await.moving_to.as_ref(), Some(&e.wt2));
    let branches = || {
        git_out(
            &e.repo,
            &["for-each-ref", "--format=%(refname)", "refs/heads/"],
        )
    };
    let before = branches();
    wt_err(
        &svc,
        GitWorktreeRequest::Create {
            session_id: sid.into(),
            branch_name: Some("must-not-exist".into()),
            base_ref: None,
        },
        ErrorCode::Conflict,
    )
    .await;
    assert_eq!(branches(), before);
    let status = wt(
        &svc,
        GitWorktreeRequest::Status {
            session_id: sid.into(),
        },
    )
    .await;
    assert!(status.unavailable && status.checkout.is_none());
    assert!(svc
        .manage_git_worktree(&actor(), rebind(sid, &e.wt2))
        .await
        .is_err());
    assert_eq!(e.native_sessions_for("session/fork").len(), 3);
    wt(&svc, unbind(sid)).await;
    let restored = binding().await;
    assert!(restored.moving_to.is_none());
    assert_eq!(restored.session_id, back.session_id);
    assert_eq!(e.native_sessions_for("session/fork").len(), 3);
    host.shutdown().await.unwrap();
    rt.shutdown().await.unwrap();
}

#[tokio::test]
async fn missing_worktree_context_reset_is_owner_confirmed_and_lazy() {
    let e = Env::new().await;
    let (rt, host, svc, sessions) = e.open_live().await;
    let sid = "missing-codex";
    let mut model = ModelSelection::without_reasoning(ModelRef {
        provider: "codex".into(),
        id: "opaque-small".into(),
    });
    model.agent_options = Some(Default::default());
    seed(&sessions, sid, AgentProviderKind::Codex, &model, &e.repo).await;
    wt(&svc, rebind(sid, &e.wt1)).await;
    let first = start_codex(&svc, sid, &model, None, None).await.unwrap();
    e.wait_idle(&svc, sid, &first.turn_id).await;
    let binding = || async {
        let json: String = sqlx::query_scalar(
            "SELECT binding_json FROM native_session_bindings WHERE session_id=?",
        )
        .bind(sid)
        .fetch_one(e.storage.pool())
        .await
        .unwrap();
        agent_protocol::acp_binding::Binding::decode(&json).unwrap()
    };
    let old = binding().await;
    git_out(&e.repo, &["worktree", "remove", e.wt1.to_str().unwrap()]);
    let expected = wt(
        &svc,
        GitWorktreeRequest::Status {
            session_id: sid.into(),
        },
    )
    .await
    .native_recovery
    .unwrap();
    let reset = |expected| GitWorktreeRequest::RecoverWithFreshContext {
        session_id: sid.into(),
        expected,
        checkout: None,
    };
    assert!(svc
        .manage_system_worktree("server", reset(expected.clone()))
        .await
        .is_err());
    let mut stale = expected.clone();
    stale.revision += 1;
    assert!(svc
        .manage_git_worktree(&actor(), reset(stale))
        .await
        .is_err());
    assert_eq!(binding().await.session_id, old.session_id);
    wt(&svc, reset(expected)).await;
    let pending = binding().await;
    assert!(pending.fresh);
    assert_eq!(pending.cwd, e.repo);
    assert_eq!(pending.session_id, old.session_id);
    let next = start_codex(&svc, sid, &model, None, None).await.unwrap();
    e.wait_idle(&svc, sid, &next.turn_id).await;
    let current = binding().await;
    assert!(!current.fresh);
    assert_eq!(current.cwd, e.repo);
    assert_ne!(current.session_id, old.session_id);
    host.shutdown().await.unwrap();
    rt.shutdown().await.unwrap();
}
