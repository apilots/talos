use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use talos_fs::{FileSystem, StdFileSystem};
use tokio::sync::oneshot;

use crate::execution::WorkerExecutionStore;

const LOCKS: [&str; 2] = ["legacy.lock", "occupancy.lock"];

async fn leased_store(dir: &Path) -> (WorkerExecutionStore, oneshot::Receiver<()>) {
    let store = WorkerExecutionStore::open(&dir.join("worker.sqlite"))
        .await
        .unwrap();
    let locks = LOCKS.map(|name| StdFileSystem.with_file_lock(&dir.join(name)).unwrap());
    let (released, observer) = oneshot::channel();
    // Tuple fields drop in order: closing the channel follows release of both locks.
    (
        store.with_runtime_lease(Arc::new((locks, released))),
        observer,
    )
}

fn assert_locks_available(dir: &Path, available: bool) {
    for name in LOCKS {
        let lock = StdFileSystem.try_file_lock(&dir.join(name)).unwrap();
        assert_eq!(lock.is_some(), available, "{name}");
    }
}

async fn assert_released(dir: &Path, observer: oneshot::Receiver<()>) {
    tokio::time::timeout(Duration::from_secs(5), observer)
        .await
        .expect("detached task must release the lease")
        .unwrap_err();
    assert_locks_available(dir, true);
}

#[tokio::test]
async fn detached_log_task_outlives_last_store_clone() {
    let dir = tempfile::tempdir().unwrap();
    let (store, released) = leased_store(dir.path()).await;
    let clone = store.clone();
    drop(store);
    assert_locks_available(dir.path(), false);

    let (resume, wait) = oneshot::channel();
    let task = clone.spawn_log_task(move |_log| wait.blocking_recv().unwrap());
    drop(task);
    drop(clone);
    assert_locks_available(dir.path(), false);

    resume.send(()).unwrap();
    assert_released(dir.path(), released).await;
}

#[tokio::test(flavor = "current_thread")]
async fn cancelled_index_publisher_retains_lease_until_commit() {
    let dir = tempfile::tempdir().unwrap();
    let (store, released) = leased_store(dir.path()).await;
    let pool = store.pool.clone();
    let mut tx = pool.begin().await.unwrap();
    sqlx::query("CREATE TABLE lease_probe (id INTEGER)")
        .execute(&mut *tx)
        .await
        .unwrap();

    // Poll once to spawn COMMIT, then cancel its caller before the task can run.
    tokio::select! {
        biased;
        _ = store.commit_index(tx, ()) => panic!("commit unexpectedly completed inline"),
        _ = std::future::ready(()) => {}
    }
    drop(store);
    assert_locks_available(dir.path(), false);
    assert_released(dir.path(), released).await;
    let rows: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM lease_probe")
        .fetch_one(&pool)
        .await
        .unwrap();
    assert_eq!(rows, 0);
}

#[tokio::test]
async fn turn_lifecycle_observer_only_wakes_for_committed_changes() {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let dir = tempfile::tempdir().unwrap();
    let (store, _released) = leased_store(dir.path()).await;
    let calls = Arc::new(AtomicUsize::new(0));
    assert!(store.observe_turn_changes({
        let calls = calls.clone();
        move || {
            calls.fetch_add(1, Ordering::Relaxed);
        }
    }));
    assert!(!store.observe_turn_changes(|| panic!("cannot replace the owner's observer")));
    let tx = store.pool.begin().await.unwrap();
    store.commit_index(tx, ()).await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let tx = store.pool.begin().await.unwrap();
    store.commit_turn_index(tx, (), true).await.unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 1);
}
