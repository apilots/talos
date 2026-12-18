use super::*;
use crate::execution_history::tests::{admit_turn, scope};

fn config(home: &tempfile::TempDir) -> Config {
    Config::default().with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()))
}

#[tokio::test]
async fn live_turn_is_not_interrupted_until_last_runtime_lease_exits() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let first = WorkerStartup::personal(&config).await.unwrap();
    assert!(first.maintenance);
    let (lease, store) = first.initialize().await.unwrap();
    assert!(store.recover_turn_logs().await.is_err());
    admit_turn(&store, &scope(), 0, 10, false).await;

    for _ in 0..2 {
        let second = WorkerStartup::personal(&config).await.unwrap();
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
    // The execution store can outlive the Worker that opened it.
    assert!(!WorkerStartup::personal(&config).await.unwrap().maintenance);
    assert!(WorkerStartup::exclusive(&config).is_err());
    drop(store);
    let restart = WorkerStartup::personal(&config).await.unwrap();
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
async fn second_personal_worker_waits_for_initialization() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let starter = WorkerStartup::personal(&config).await.unwrap();
    let mut joining = Box::pin(WorkerStartup::personal(&config));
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
async fn exclusive_worker_excludes_personal_startup() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let exclusive = WorkerStartup::exclusive(&config).unwrap();
    assert!(exclusive.maintenance);
    assert!(WorkerStartup::personal(&config)
        .await
        .err()
        .unwrap()
        .is_code(ErrorCode::SessionHeld));
}

#[tokio::test]
async fn swarm_store_cannot_outlive_its_namespace_lease() {
    let home = tempfile::tempdir().unwrap();
    let config = config(&home);
    let (lease, journal) = WorkerStartup::exclusive(&config)
        .unwrap()
        .initialize()
        .await
        .unwrap();
    let swarm = lease.open_swarm_store().await.unwrap();

    drop(lease);
    drop(journal);
    assert!(WorkerStartup::exclusive(&config).is_err());
    assert!(config
        .talos_paths()
        .data_dir
        .join("worker/swarm.sqlite")
        .is_file());

    drop(swarm);
    assert!(WorkerStartup::exclusive(&config).is_ok());
}
