use super::*;
use crate::agent::execution_history::tests::{admit_turn, scope};

fn config(home: &tempfile::TempDir) -> Config {
    Config::default().with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()))
}

#[tokio::test]
async fn live_turn_is_not_interrupted_until_last_runtime_lease_exits() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let first = ExecutionStartup::personal(&config).await.unwrap();
    assert!(first.maintenance);
    let (lease, store) = first.initialize().await.unwrap();
    assert!(store.recover_turn_logs().await.is_err());
    admit_turn(&store, &scope(), 0, 10, false).await;

    for _ in 0..2 {
        let second = ExecutionStartup::personal(&config).await.unwrap();
        assert!(!second.maintenance);
        let (_second_lease, second_store) = second.initialize().await.unwrap();
        assert!(second_store
            .terminal_events(&scope().session_id, None, 10)
            .await
            .unwrap()
            .is_empty());
        assert!(second_store
            .execution_state(&scope())
            .await
            .unwrap()
            .unwrap()
            .active_turn
            .is_some());
    }
    drop(lease);
    // The execution store can outlive the process that opened it.
    assert!(
        !ExecutionStartup::personal(&config)
            .await
            .unwrap()
            .maintenance
    );
    assert!(ExecutionStartup::exclusive(&config).is_err());
    drop(store);
    let restart = ExecutionStartup::personal(&config).await.unwrap();
    assert!(restart.maintenance);
    let (_lease, store) = restart.initialize().await.unwrap();
    let terminal = store
        .terminal_events(&scope().session_id, None, 10)
        .await
        .unwrap();
    assert_eq!(terminal.len(), 1);
    assert!(
        matches!(&terminal[0].1.payload, talos_agent_api::AgentEventPayload::TurnFailed(failed) if failed.error.code == ErrorCode::Cancelled)
    );
}

#[tokio::test]
async fn second_personal_runtime_waits_for_initialization() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let starter = ExecutionStartup::personal(&config).await.unwrap();
    let mut joining = Box::pin(ExecutionStartup::personal(&config));
    assert!(
        tokio::time::timeout(std::time::Duration::from_millis(100), &mut joining)
            .await
            .is_err()
    );
    let _first = starter.initialize().await.unwrap();
    let joined = joining.await.unwrap();
    assert!(!joined.maintenance);
    joined.initialize().await.unwrap();
}

#[tokio::test]
async fn exclusive_runtime_excludes_personal_startup() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let exclusive = ExecutionStartup::exclusive(&config).unwrap();
    assert!(exclusive.maintenance);
    assert!(ExecutionStartup::personal(&config)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::SessionHeld));
}

#[tokio::test]
async fn runtime_locks_use_the_unified_data_namespace() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let startup = ExecutionStartup::personal(&config).await.unwrap();
    let directory = &config.talos_paths().data_dir;
    assert!(directory.join("startup.lock").exists());
    assert!(directory.join("execution.lock").exists());
    assert!(!directory.join("worker").exists());
    assert!(!directory.join("worker/startup.lock").exists());
    assert!(!directory.join("worker/execution.lock").exists());
    assert!(!directory.join("worker.startup.lock").exists());
    assert!(!directory.join("worker.execution.lock").exists());
    let (_lease, store) = startup.initialize().await.unwrap();
    let _worktree = store.lock_worktree_mutations().unwrap();
    assert!(directory.join("talos.db.worktrees.lock").exists());
    assert!(!directory.join("worker").exists());
    assert!(!directory
        .join("worker/execution.sqlite.worktrees.lock")
        .exists());
    assert!(std_fs()
        .try_file_lock(&directory.join("execution.lock"))
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn initialization_rejects_a_live_legacy_worker_namespace() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let old = config.talos_paths().data_dir.join("worker/execution.lock");
    let _legacy = std_fs().try_shared_file_lock(&old).unwrap().unwrap();
    let startup = ExecutionStartup::personal(&config).await.unwrap();
    assert!(startup
        .initialize()
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::SessionHeld));
    assert!(old.exists());
}
