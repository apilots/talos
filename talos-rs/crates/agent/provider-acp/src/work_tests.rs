use super::*;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::{schema, ActiveSession, ConnectionTo};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client};
use tokio::sync::mpsc;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", uuid_like()));
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn uuid_like() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

fn fixture_script() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/agent.py")
}

fn read_logged_methods(log_path: &Path) -> Vec<String> {
    let contents = std::fs::read_to_string(log_path).unwrap_or_default();
    contents
        .lines()
        .filter_map(|line| serde_json::from_str::<serde_json::Value>(line).ok())
        .filter_map(|entry| {
            entry
                .get("method")
                .and_then(|m| m.as_str())
                .map(str::to_owned)
        })
        .collect()
}

struct TestAdapter {
    connection: ConnectionTo<Agent>,
    updates: mpsc::UnboundedReceiver<(schema::SessionId, schema::SessionUpdate)>,
    driver: tokio::task::JoinHandle<()>,
}

impl TestAdapter {
    async fn start(log_path: &Path) -> Self {
        let (ready_tx, mut ready_rx) = mpsc::channel(1);
        let (update_tx, updates) = mpsc::unbounded_channel();
        let launch = AcpAgentConfig::new("python3").args([
            fixture_script().to_string_lossy().into_owned(),
            log_path.to_string_lossy().into_owned(),
        ]);

        let driver = tokio::spawn(async move {
            let client = Client.v2().name("talos-work-test").on_receive_notification(
                async move |note: schema::UpdateSessionNotification, _: ConnectionTo<Agent>| {
                    let _ = update_tx.send((note.session_id, note.update));
                    Ok(())
                },
                agent_client_protocol::on_receive_notification!(),
            );
            let _ = client
                .connect_with(AcpAgent::new(launch), async move |connection| {
                    let init = connection
                        .send_request(schema::InitializeRequest::new(
                            ProtocolVersion::V2,
                            schema::Implementation::new("talos", "0.1.0"),
                        ))
                        .block_task()
                        .await?;
                    assert!(init.capabilities.session.is_some());
                    let _ = ready_tx.send(connection.clone()).await;
                    connection.terminated().await;
                    Ok(())
                })
                .await;
        });

        let connection = tokio::time::timeout(Duration::from_secs(10), ready_rx.recv())
            .await
            .expect("adapter startup timeout")
            .expect("adapter initialized");

        Self {
            connection,
            updates,
            driver,
        }
    }

    async fn new_session(&self, cwd: &Path) -> ActiveSession<Agent> {
        self.connection
            .build_session_from(schema::NewSessionRequest::new(cwd))
            .start_session()
            .block_task()
            .await
            .expect("new session")
            .session
    }

    async fn resume_session(&self, id: &schema::SessionId, cwd: &Path) -> ActiveSession<Agent> {
        self.connection
            .resume_session_from(schema::ResumeSessionRequest::new(id.clone(), cwd))
            .start_session()
            .block_task()
            .await
            .expect("resume session")
            .session
    }
}

async fn drain_until_idle(
    updates: &mut mpsc::UnboundedReceiver<(schema::SessionId, schema::SessionUpdate)>,
    work: &Mutex<Work>,
    target: &schema::SessionId,
) {
    tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let (session_id, update) = updates.recv().await.expect("adapter update");
            if &session_id != target {
                continue;
            }
            let is_idle = matches!(
                update,
                schema::SessionUpdate::StateUpdate(schema::StateUpdate::Idle(_))
            );
            work.lock().unwrap().observe(&update);
            if is_idle {
                break;
            }
        }
    })
    .await
    .expect("wait for idle update");
}

#[tokio::test]
async fn graceful_close_with_terminal_stop_grace_stops_active_terminals_before_closing_session() {
    let dir = TempDir::new("talos-work-grace");
    let log_path = dir.path().join("claude.jsonl");
    let cwd = dir.path().join("workspace");
    std::fs::create_dir_all(&cwd).unwrap();

    let mut adapter = TestAdapter::start(&log_path).await;
    let work: Arc<Mutex<Work>> = Default::default();
    let session = adapter.new_session(&cwd).await;
    let session_id = session.session_id().clone();
    work.lock().unwrap().attach(&session_id);

    session
        .send_prompt_blocks(vec![schema::ContentBlock::from("background")])
        .block_task()
        .await
        .unwrap();
    drain_until_idle(&mut adapter.updates, &work, &session_id).await;

    let items = work.lock().unwrap().items().unwrap();
    let term = items
        .iter()
        .find(|item| item.kind == Kind::Terminal && item.id == "term-1")
        .expect("active terminal term-1");
    assert_eq!(term.status, Some(Status::Running));
    assert!(term.cancellable);

    let grace = Duration::from_millis(35);
    let started = Instant::now();
    stop_terminals(&work, &adapter.connection, &session_id, grace).await;
    let elapsed = started.elapsed();
    session.close().block_task().await.unwrap();

    assert!(
        elapsed >= Duration::from_millis(25),
        "expected terminal stop grace wait, elapsed={elapsed:?}"
    );
    let methods = read_logged_methods(&log_path);
    let cancel_pos = methods
        .iter()
        .position(|m| m == "terminal/cancel")
        .expect("terminal/cancel logged");
    let close_pos = methods
        .iter()
        .position(|m| m == "session/close")
        .expect("session/close logged");
    assert!(cancel_pos < close_pos, "methods={methods:?}");

    drop(adapter.connection);
    adapter.driver.abort();
}

#[tokio::test]
async fn forced_adapter_loss_marks_missing_shells_unknown_and_disables_stop_on_reconnect() {
    let dir = TempDir::new("talos-work-loss");
    let log_path = dir.path().join("claude.jsonl");
    let cwd = dir.path().join("workspace");
    std::fs::create_dir_all(&cwd).unwrap();

    let mut adapter1 = TestAdapter::start(&log_path).await;
    let work: Arc<Mutex<Work>> = Default::default();
    let session1 = adapter1.new_session(&cwd).await;
    let session1_id = session1.session_id().clone();
    work.lock().unwrap().attach(&session1_id);

    session1
        .send_prompt_blocks(vec![schema::ContentBlock::from("background")])
        .block_task()
        .await
        .unwrap();
    drain_until_idle(&mut adapter1.updates, &work, &session1_id).await;
    assert!(work.lock().unwrap().has_active());

    // Simulate forced adapter loss: trigger abrupt process exit without session/close.
    let session2 = adapter1.new_session(&cwd).await;
    let _ = session2
        .send_prompt_blocks(vec![schema::ContentBlock::from("disconnect")])
        .block_task()
        .await;
    let _ = tokio::time::timeout(Duration::from_secs(5), adapter1.driver).await;

    // Reconnect a fresh adapter process and resume session-1 where term-1 is missing from snapshot.
    let mut adapter2 = TestAdapter::start(&log_path).await;
    work.lock().unwrap().attach(&session1_id);
    let resumed = adapter2.resume_session(&session1_id, &cwd).await;
    drain_until_idle(&mut adapter2.updates, &work, &session1_id).await;

    let items = work.lock().unwrap().items().unwrap();
    let term = items
        .iter()
        .find(|item| item.kind == Kind::Terminal && item.id == "term-1")
        .expect("previously active terminal retained as missing");
    assert_eq!(term.status, None);
    assert!(!term.cancellable);

    let err = cancel(
        &work,
        &adapter2.connection,
        &session1_id,
        Kind::Terminal,
        "term-1",
    )
    .await
    .expect_err("stop must be disabled for missing shell");
    assert!(err.is_code(ErrorCode::InvalidRequest));
    assert!(
        !read_logged_methods(&log_path)
            .iter()
            .any(|m| m == "terminal/cancel"),
        "terminal/cancel must not be sent after adapter loss"
    );

    resumed.close().block_task().await.unwrap();
    drop(adapter2.connection);
    adapter2.driver.abort();
}
