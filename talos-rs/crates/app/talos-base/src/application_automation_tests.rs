use super::*;

use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;

use talos_auth::{AuthService, OpenModeUserService, RequestIdentity};
use talos_config::{Config, TalosPaths};
use talos_fs::FileSystem;
use talos_router::RouterImpl;
use talos_service::coordinator::Coordinator;
use talos_service::{NodeAccess, TalosService, TimelineEventService};
use talos_storage::SqliteStorage;
use talos_store::node::{
    ListNodesParams, NodePageRecord, NodeRecord, NodeStore, RenameNodeParams, SetNodeStatusParams,
    SqliteNodeStore,
};
use talos_store::project::SqliteProjectStore;
use talos_store::session::SqliteSessionStore;
use talos_types::{NodeInfo, NodeStatus};
use tokio::sync::Notify;

struct TestAuthService;

#[async_trait::async_trait]
impl AuthService for TestAuthService {
    async fn logout(&self, _: &RequestIdentity) -> TalosResult<()> {
        Ok(())
    }

    async fn verify_access_token(&self, _: &str) -> TalosResult<RequestIdentity> {
        Ok(RequestIdentity::auth_disabled())
    }
}

struct CountingNodeStore {
    inner: Arc<SqliteNodeStore>,
    get_calls: Arc<AtomicUsize>,
}

#[async_trait::async_trait]
impl NodeStore for CountingNodeStore {
    async fn upsert_local(&self, status: NodeStatus, now_at: i64) -> TalosResult<NodeRecord> {
        self.inner.upsert_local(status, now_at).await
    }

    async fn get(&self, node_id: &str) -> TalosResult<Option<NodeRecord>> {
        self.get_calls.fetch_add(1, Ordering::SeqCst);
        self.inner.get(node_id).await
    }

    async fn delete_owned(&self, node_id: &str, owner: &str) -> TalosResult<()> {
        self.inner.delete_owned(node_id, owner).await
    }

    async fn list(&self, params: ListNodesParams) -> TalosResult<NodePageRecord> {
        self.inner.list(params).await
    }

    async fn rename(&self, params: RenameNodeParams) -> TalosResult<NodeRecord> {
        self.inner.rename(params).await
    }

    async fn set_status(&self, params: SetNodeStatusParams) -> TalosResult<NodeRecord> {
        self.inner.set_status(params).await
    }

    async fn cache_remote_computer(&self, node: &NodeInfo) -> TalosResult<()> {
        self.inner.cache_remote_computer(node).await
    }
}

async fn maintenance_fixture(
    home: &std::path::Path,
) -> (
    Config,
    Arc<CountingNodeStore>,
    Arc<TalosService>,
    DreamMemoryMaintenance,
) {
    let paths = TalosPaths::from_home(home.to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    config.automation.profile_usage_retention.cron = "0 0 0 1 1 *".into();
    config.automation.dream_memory_maintenance.cron = "0 0 0 1 1 *".into();

    let storage = Arc::new(SqliteStorage::new(":memory:").await.unwrap());
    let migration_dir =
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../../conf/migrations/sqlite");
    talos_store::migration::run_migrations(storage.pool(), &migration_dir)
        .await
        .unwrap();

    let sqlite_nodes = Arc::new(SqliteNodeStore::new(&storage));
    let counting_nodes = Arc::new(CountingNodeStore {
        inner: sqlite_nodes.clone(),
        get_calls: Arc::new(AtomicUsize::new(0)),
    });
    let sessions = Arc::new(SqliteSessionStore::new(storage.clone()).await.unwrap());
    let projects = Arc::new(SqliteProjectStore::new(storage).await.unwrap());
    let coordinator = Arc::new(Coordinator::new(
        Arc::new(RouterImpl::new()),
        sessions.clone(),
        sqlite_nodes,
    ));
    let node_access = NodeAccess::local(
        counting_nodes.clone(),
        Arc::new(agent_protocol::KeyedLocks::default()),
    );
    let service = Arc::new(TalosService::new(
        coordinator.clone(),
        node_access,
        sessions.clone(),
        projects,
        Arc::new(TimelineEventService::new()),
        config.clone(),
        Arc::new(TestAuthService),
        Arc::new(OpenModeUserService),
    ));
    let memory = DreamMemoryMaintenance::new(
        sessions,
        service.clone(),
        coordinator,
        config.automation.dream_memory_maintenance.clone(),
    );
    (config, counting_nodes, service, memory)
}

#[tokio::test]
async fn start_maintenance_disables_background_jobs_when_loop_scan_is_false() {
    let home = tempfile::tempdir().unwrap();
    let (config, nodes, service, memory) = maintenance_fixture(home.path()).await;

    let automation = start_maintenance(nodes.clone(), service, &config, memory, Vec::new(), false)
        .await
        .unwrap();
    assert!(automation.jobs().await.unwrap().is_empty());
    assert_eq!(nodes.get_calls.load(Ordering::SeqCst), 0);
    automation.shutdown().await.unwrap();
}

#[tokio::test]
async fn maintenance_lock_prevents_concurrent_execution_and_allows_takeover_after_release() {
    let home = tempfile::tempdir().unwrap();
    let paths = TalosPaths::from_home(home.path().to_path_buf());
    paths.ensure_base_dirs().unwrap();
    let mut config = Config::default().with_runtime_paths(paths);
    config.apply_derived_paths();
    let lock_path = maintenance_lock_path(&config);

    let entered = Arc::new(Notify::new());
    let release = Arc::new(Notify::new());
    let first_runs = Arc::new(AtomicUsize::new(0));
    let second_runs = Arc::new(AtomicUsize::new(0));

    let first_handle = tokio::spawn({
        let lock_path = lock_path.clone();
        let entered = Arc::clone(&entered);
        let release = Arc::clone(&release);
        let first_runs = Arc::clone(&first_runs);
        async move {
            run_with_maintenance_lock(lock_path, "profile-usage-retention", move || async move {
                first_runs.fetch_add(1, Ordering::SeqCst);
                entered.notify_one();
                release.notified().await;
                Ok(())
            })
            .await
        }
    });

    tokio::time::timeout(Duration::from_secs(3), entered.notified())
        .await
        .unwrap();

    // Concurrent runner sharing the same data_dir skips cleanly while first holds the lock.
    run_with_maintenance_lock(lock_path.clone(), "dream-memory-maintenance", {
        let second_runs = Arc::clone(&second_runs);
        move || async move {
            second_runs.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })
    .await
    .unwrap();
    assert_eq!(first_runs.load(Ordering::SeqCst), 1);
    assert_eq!(second_runs.load(Ordering::SeqCst), 0);

    // Release first runner -> lock drops and second runner seamlessly takes over.
    release.notify_one();
    first_handle.await.unwrap().unwrap();

    run_with_maintenance_lock(lock_path, "dream-memory-maintenance", {
        let second_runs = Arc::clone(&second_runs);
        move || async move {
            second_runs.fetch_add(1, Ordering::SeqCst);
            Ok(())
        }
    })
    .await
    .unwrap();
    assert_eq!(second_runs.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn start_maintenance_skips_while_shared_data_dir_lock_held_and_takes_over_after_release() {
    let home = tempfile::tempdir().unwrap();
    let (config, nodes, service, memory) = maintenance_fixture(home.path()).await;
    let lock_path = maintenance_lock_path(&config);

    // Simulate process A holding the exclusive cross-process maintenance lock.
    let process_a_lock = talos_fs::std_fs()
        .try_file_lock(&lock_path)
        .unwrap()
        .expect("initial maintenance lock must succeed");

    // Process B starts against the same TALOS_HOME / data_dir; cron_on_start skips cleanly.
    let automation = start_maintenance(nodes.clone(), service, &config, memory, Vec::new(), true)
        .await
        .unwrap();
    assert_eq!(automation.jobs().await.unwrap().len(), 2);
    assert_eq!(nodes.get_calls.load(Ordering::SeqCst), 0);

    // Manual run_once while lock is held also skips cleanly with zero errors.
    automation
        .run_once("profile-usage-retention")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        loop {
            let jobs = automation.jobs().await.unwrap();
            let job = jobs
                .iter()
                .find(|job| job.name == "profile-usage-retention")
                .unwrap();
            if !job.running && job.last_finished_at.is_some() {
                assert_eq!(job.last_error, None);
                break;
            }
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(nodes.get_calls.load(Ordering::SeqCst), 0);

    // Process A exits / releases its lock -> Process B seamlessly takes over.
    drop(process_a_lock);
    automation
        .run_once("profile-usage-retention")
        .await
        .unwrap();
    tokio::time::timeout(Duration::from_secs(3), async {
        while nodes.get_calls.load(Ordering::SeqCst) == 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    assert_eq!(nodes.get_calls.load(Ordering::SeqCst), 1);

    automation.shutdown().await.unwrap();
}
