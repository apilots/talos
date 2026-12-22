use super::*;
use crate::worker::workspace::fs::worktree::placement::tests::repository;
use futures_util::StreamExt;
use std::sync::atomic::{AtomicUsize, Ordering};
use talos_store::WorkerExecutionStore;
use talos_types::WorktreeUpdate;

#[tokio::test]
async fn rejects_unsafe_output_echo_failure_and_timeout() {
    for value in [
        "",
        "Fix-login",
        "fix--login",
        "-fix",
        "fix-",
        "talos/fix",
        "../fix",
        "fix\nlogin",
        "`fix`",
        "修复",
        "123",
        "original-input",
        &"a".repeat(49),
    ] {
        let value = value.to_owned();
        let generate = move |_: String| -> BoxFuture<'static, Option<String>> {
            Box::pin(std::future::ready(Some(value.clone())))
        };
        assert_eq!(propose(&generate, "original-input", TIMEOUT).await, None);
    }
    let failed: &Generator = &|_| Box::pin(std::future::ready(None));
    let stalled: &Generator = &|_| Box::pin(std::future::pending());
    assert_eq!(propose(failed, "input", TIMEOUT).await, None);
    assert_eq!(propose(stalled, "input", Duration::ZERO).await, None);
}

#[tokio::test]
async fn naming_runs_outside_lock_and_replay_uses_receipt_not_model_input() {
    let temp = tempfile::tempdir().unwrap();
    let root = temp.path().canonicalize().unwrap();
    let repo = root.join("repo");
    repository(&repo).await;
    let store = WorkerExecutionStore::open(&root.join("worker.sqlite"))
        .await
        .unwrap();
    let home = root.join(".talos");
    let mut service = WorkerWorktreeService::new(Arc::new(store), home.clone());
    let lock_probe = service.clone();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    service.naming = Some(Arc::new(move |input| {
        counter.fetch_add(1, Ordering::SeqCst);
        let probe = lock_probe.clone();
        Box::pin(async move {
            let _guard = probe.execution_guard().await.unwrap();
            assert_eq!(input, "修".repeat(INPUT_CHARS));
            Some("fix-login-v2\n".into())
        })
    }));
    for (session, explicit, expected, blocks) in [
        (
            "generated",
            None,
            "fix-login-v2",
            vec!["  ".into(), "修".repeat(INPUT_CHARS + 1), "later".into()],
        ),
        ("blank", None, "worktree", vec!["  ".into()]),
        (
            "explicit",
            Some("tool-name"),
            "tool-name",
            vec!["ignored".into()],
        ),
    ] {
        for turn_text in [blocks, vec!["retry".into()], vec![]] {
            let request = WorktreeRequest {
                turn_text,
                session_id: session.into(),
                operation_id: session.into(),
                directory: Some(repo.clone()),
                caller: None,
                command: WorktreeCommand::Place {
                    placement: GitPlacement::CreateWorktree {
                        branch_name: explicit.map(str::to_owned),
                        base_ref: None,
                    },
                },
            };
            let mut stream = service.execute("alice".into(), request);
            let checkout = loop {
                match stream.next().await.unwrap().unwrap() {
                    WorktreeUpdate::Completed(result) => {
                        break result.binding.unwrap().checkout_root
                    }
                    WorktreeUpdate::Notice(_) => continue,
                }
            };
            assert_eq!(checkout, home.join("worktrees/repo").join(expected));
        }
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
}
