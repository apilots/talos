use super::*;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use agent_client_protocol::schema::ProtocolVersion;
use agent_client_protocol::v2::{schema, ConnectionTo};
use agent_client_protocol::{AcpAgent, AcpAgentConfig, Agent, Client};
use talos_agent::{AgentEventPipeline, AgentEventReducer};
use talos_agent_api::{AgentEventPayload, AgentTurnRef, AgentTurnStarted};
use talos_run_control::{ActiveRunControl, CancellationPolicy, RunControlScope, RunTermination};

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", unique_suffix()));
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

fn unique_suffix() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(1);
    format!(
        "{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

const COMPACT_FIXTURE_SCRIPT: &str = r#"
import json
import sys
from pathlib import Path

log_path = Path(sys.argv[1])
mode = sys.argv[2]

def log(value):
    with log_path.open("a", encoding="utf-8") as f:
        f.write(json.dumps(value) + "\n")

def send(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)

def respond(req, result):
    send({"id": req["id"], "result": result})

def update(sid, upd):
    send({"method": "session/update", "params": {"sessionId": sid, "update": upd}})

for line in sys.stdin:
    req = json.loads(line)
    method = req.get("method")
    if method is None:
        continue
    params = req.get("params", {})
    log({"method": method, "params": params})
    if method == "initialize":
        respond(req, {
            "protocolVersion": 2,
            "info": {"name": "compact-fixture", "version": "1"},
            "capabilities": {"session": {"prompt": {}}}
        })
    elif method == "session/new":
        sid = "cmp-session-1"
        if mode != "no-command":
            update(sid, {
                "sessionUpdate": "available_commands_update",
                "availableCommands": [{"type": "command", "name": "compact", "description": "Compact context"}]
            })
        respond(req, {"sessionId": sid, "configOptions": []})
    elif method == "session/prompt":
        sid = params["sessionId"]
        respond(req, {"messageId": "msg-compact"})
        update(sid, {"sessionUpdate": "state_update", "state": "running", "background": []})
        if mode == "native":
            update(sid, {"sessionUpdate": "compaction_update", "compactionId": "c-1", "status": "in_progress"})
            update(sid, {"sessionUpdate": "compaction_summary_chunk", "compactionId": "c-1", "content": {"type": "text", "text": "Kept "}})
            update(sid, {"sessionUpdate": "compaction_summary_chunk", "compactionId": "c-1", "content": {"type": "text", "text": "decisions"}})
            update(sid, {"sessionUpdate": "compaction_update", "compactionId": "c-1", "status": "completed"})
            update(sid, {"sessionUpdate": "usage_update", "used": 1200, "size": 10000})
            update(sid, {
                "sessionUpdate": "state_update",
                "state": "idle",
                "stopReason": "end_turn",
                "usage": {"totalTokens": 15, "inputTokens": 10, "outputTokens": 5},
                "background": []
            })
        elif mode == "fallback":
            update(sid, {"sessionUpdate": "agent_message_chunk", "messageId": "m-1", "content": {"type": "text", "text": "Fallback summary"}})
            update(sid, {"sessionUpdate": "usage_update", "used": 800, "size": 8000})
            update(sid, {"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn", "background": []})
        elif mode == "failed":
            update(sid, {"sessionUpdate": "compaction_update", "compactionId": "c-err", "status": "failed", "error": "adapter failed"})
            update(sid, {"sessionUpdate": "state_update", "state": "idle", "stopReason": "end_turn", "background": []})
        elif mode == "cancel":
            update(sid, {"sessionUpdate": "compaction_update", "compactionId": "c-can", "status": "in_progress"})
    elif method == "session/cancel":
        sid = params["sessionId"]
        update(sid, {"sessionUpdate": "compaction_update", "compactionId": "c-can", "status": "cancelled"})
        update(sid, {"sessionUpdate": "state_update", "state": "idle", "stopReason": "cancelled", "background": []})
        respond(req, {})
    elif method == "session/close":
        respond(req, {})
"#;

struct CompactFixture {
    _dir: TempDir,
    log_path: PathBuf,
    session: Session,
    incoming: mpsc::Receiver<Incoming>,
    driver: tokio::task::JoinHandle<()>,
}

impl CompactFixture {
    async fn start(mode: &str) -> Self {
        let dir = TempDir::new("talos-compact-test");
        let script = dir.path().join("adapter.py");
        let log_path = dir.path().join("events.jsonl");
        let cwd = dir.path().join("workspace");
        std::fs::write(&script, COMPACT_FIXTURE_SCRIPT).unwrap();
        std::fs::create_dir_all(&cwd).unwrap();

        let (ready_tx, mut ready_rx) = mpsc::channel(1);
        let (incoming_tx, incoming_rx) = mpsc::channel(64);
        let launch = AcpAgentConfig::new("python3").args([
            script.to_string_lossy().into_owned(),
            log_path.to_string_lossy().into_owned(),
            mode.to_owned(),
        ]);

        let driver = tokio::spawn(async move {
            let client = Client
                .v2()
                .name("talos-compact-test")
                .on_receive_notification(
                    async move |note: schema::UpdateSessionNotification, _: ConnectionTo<Agent>| {
                        let _ = incoming_tx
                            .send(Incoming::Update(Box::new(note.update)))
                            .await;
                        Ok(())
                    },
                    agent_client_protocol::on_receive_notification!(),
                );
            let res = client
                .connect_with(AcpAgent::new(launch), async move |connection| {
                    connection
                        .send_request(schema::InitializeRequest::new(
                            ProtocolVersion::V2,
                            schema::Implementation::new("talos", "0.1.0"),
                        ))
                        .block_task()
                        .await?;
                    let started = connection
                        .build_session_from(schema::NewSessionRequest::new(&cwd))
                        .start_session()
                        .block_task()
                        .await?;
                    let _ = ready_tx.send(started.session).await;
                    connection.terminated().await;
                    Ok(())
                })
                .await;
            if let Err(err) = res {
                panic!("compact fixture client failed: {err:?}");
            }
        });

        let active = tokio::time::timeout(Duration::from_secs(10), ready_rx.recv())
            .await
            .expect("fixture timeout")
            .expect("fixture started");

        Self {
            _dir: dir,
            log_path,
            session: Session::V2(active),
            incoming: incoming_rx,
            driver,
        }
    }

    fn logged_requests(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(&self.log_path)
            .unwrap_or_default()
            .lines()
            .filter_map(|line| serde_json::from_str(line).ok())
            .collect()
    }
}

impl Drop for CompactFixture {
    fn drop(&mut self) {
        self.driver.abort();
    }
}

fn new_cancellation() -> (Arc<ActiveRunControl>, Cancellation) {
    let control = Arc::new(ActiveRunControl::new(RunControlScope::SessionOperation {
        session_id: "session".into(),
        operation_id: "op".into(),
    }));
    let cancellation = control.cancellation();
    (control, cancellation)
}

#[tokio::test]
async fn no_binding_emits_complete_no_changes_lifecycle() {
    let identity = AgentTurnRef::new("session", "compact-turn");
    let (pipeline, events, mut receiver) = AgentEventPipeline::fresh(identity.clone());
    let admission = pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();

    let result = emit_no_changes(&events).await.unwrap();
    assert_eq!(result.usage, TokenUsage::default());

    let checkpoint = pipeline.checkpoint().await;
    assert_eq!(checkpoint.messages.len(), 1);
    assert_eq!(checkpoint.messages[0].status, AgentMessageStatus::Completed);
    let AgentMessageBlockContent::ContextCompaction(content) =
        &checkpoint.messages[0].blocks[0].content
    else {
        panic!("expected ContextCompaction block");
    };
    assert_eq!(content.trigger, ContextCompactionTrigger::UserRequested);
    assert_eq!(content.stage, ContextCompactionStage::Completed);
    assert_eq!(content.outcome, Some(ContextCompactionOutcome::NoChanges));

    let mut replay = AgentEventReducer::new(identity);
    replay.apply(admission).unwrap();
    while let Ok(event) = receiver.try_recv() {
        replay.apply(event).unwrap();
    }
    assert_eq!(replay.checkpoint(), checkpoint);
}

#[tokio::test]
async fn rejects_when_live_available_commands_omit_compact() {
    let mut fixture = CompactFixture::start("no-command").await;
    let (_pipeline, events, _rx) = AgentEventPipeline::fresh(AgentTurnRef::new("s", "t"));
    let (_c1, cancel) = new_cancellation();
    let (_c2, session_cancel) = new_cancellation();
    let mut prompt = PromptState::Idle;
    let mut v1_in_flight = 0;
    let mut response = None;
    let mut context_window = ContextWindowState::default();
    let mut available_commands = Vec::new();
    let mut target = CompactTarget {
        session: &fixture.session,
        incoming: &mut fixture.incoming,
        prompt: &mut prompt,
        v1_in_flight: &mut v1_in_flight,
        response: &mut response,
        context_window: &mut context_window,
        available_commands: &mut available_commands,
    };

    let err = compact_target(&mut target, &events, &cancel, &session_cancel)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::InvalidRequest));
    assert!(
        !fixture
            .logged_requests()
            .iter()
            .any(|req| req["method"] == "session/prompt"),
        "must never send /compact when command is not advertised"
    );
}

#[tokio::test]
async fn compact_dispatches_raw_command_and_updates_context_usage_and_summary() {
    let mut fixture = CompactFixture::start("native").await;

    let (pipeline, events, _rx) = AgentEventPipeline::fresh(AgentTurnRef::new("s", "t"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (_c1, cancel) = new_cancellation();
    let (_c2, session_cancel) = new_cancellation();
    let mut prompt = PromptState::Idle;
    let mut v1_in_flight = 0;
    let mut response = None;
    let mut context_window = ContextWindowState::default();
    let mut available_commands = Vec::new();
    let mut target = CompactTarget {
        session: &fixture.session,
        incoming: &mut fixture.incoming,
        prompt: &mut prompt,
        v1_in_flight: &mut v1_in_flight,
        response: &mut response,
        context_window: &mut context_window,
        available_commands: &mut available_commands,
    };

    let result = compact_target(&mut target, &events, &cancel, &session_cancel)
        .await
        .unwrap();
    assert_eq!(result.usage.total_tokens, 15);
    assert_eq!(result.usage.input_tokens, 10);
    assert_eq!(result.usage.output_tokens, 5);

    let prompts: Vec<_> = fixture
        .logged_requests()
        .into_iter()
        .filter(|req| req["method"] == "session/prompt")
        .collect();
    assert_eq!(prompts.len(), 1);
    let sent_blocks = prompts[0]["params"]["prompt"].as_array().unwrap();
    assert_eq!(sent_blocks.len(), 1);
    assert_eq!(sent_blocks[0]["text"], "/compact");

    let checkpoint = pipeline.checkpoint().await;
    let context = checkpoint.metrics.context.unwrap();
    assert_eq!(context.used_tokens, 1200);
    assert_eq!(context.context_window_tokens, 10000);
    let AgentMessageBlockContent::ContextCompaction(content) =
        &checkpoint.messages[0].blocks[0].content
    else {
        panic!("expected ContextCompaction block");
    };
    assert_eq!(content.trigger, ContextCompactionTrigger::UserRequested);
    assert_eq!(content.stage, ContextCompactionStage::Completed);
    assert_eq!(content.outcome, Some(ContextCompactionOutcome::Applied));
    assert_eq!(content.message.as_deref(), Some("Kept decisions"));
}

#[tokio::test]
async fn compact_uses_assistant_summary_fallback_when_no_compaction_update_arrives() {
    let mut fixture = CompactFixture::start("fallback").await;

    let (pipeline, events, _rx) = AgentEventPipeline::fresh(AgentTurnRef::new("s", "t"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (_c1, cancel) = new_cancellation();
    let (_c2, session_cancel) = new_cancellation();
    let mut prompt = PromptState::Idle;
    let mut v1_in_flight = 0;
    let mut response = None;
    let mut context_window = ContextWindowState::default();
    let mut available_commands = Vec::new();
    let mut target = CompactTarget {
        session: &fixture.session,
        incoming: &mut fixture.incoming,
        prompt: &mut prompt,
        v1_in_flight: &mut v1_in_flight,
        response: &mut response,
        context_window: &mut context_window,
        available_commands: &mut available_commands,
    };

    compact_target(&mut target, &events, &cancel, &session_cancel)
        .await
        .unwrap();

    let checkpoint = pipeline.checkpoint().await;
    assert_eq!(checkpoint.metrics.context.unwrap().used_tokens, 800);
    let AgentMessageBlockContent::ContextCompaction(content) =
        &checkpoint.messages[0].blocks[0].content
    else {
        panic!("expected ContextCompaction block");
    };
    assert_eq!(content.trigger, ContextCompactionTrigger::UserRequested);
    assert_eq!(content.stage, ContextCompactionStage::Completed);
    assert_eq!(content.outcome, Some(ContextCompactionOutcome::Applied));
    assert_eq!(content.message.as_deref(), Some("Fallback summary"));
}

#[tokio::test]
async fn compact_surfaces_failed_compaction_update_and_handles_cancellation_drain() {
    let mut failed = CompactFixture::start("failed").await;
    let (pipeline, events, _rx) = AgentEventPipeline::fresh(AgentTurnRef::new("s", "t"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (_c1, cancel) = new_cancellation();
    let (_c2, session_cancel) = new_cancellation();
    let mut prompt = PromptState::Idle;
    let mut v1_in_flight = 0;
    let mut response = None;
    let mut context_window = ContextWindowState::default();
    let mut available_commands = Vec::new();
    let err = compact_target(
        &mut CompactTarget {
            session: &failed.session,
            incoming: &mut failed.incoming,
            prompt: &mut prompt,
            v1_in_flight: &mut v1_in_flight,
            response: &mut response,
            context_window: &mut context_window,
            available_commands: &mut available_commands,
        },
        &events,
        &cancel,
        &session_cancel,
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::ContextCompactionFailed));
    assert_eq!(
        pipeline.checkpoint().await.messages[0].status,
        AgentMessageStatus::Failed
    );

    // Cancellation drains until Idle and returns ErrorCode::Cancelled.
    let mut cancelling = CompactFixture::start("cancel").await;
    let (pipeline, events, _rx) = AgentEventPipeline::fresh(AgentTurnRef::new("s", "t-can"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (control, cancel) = new_cancellation();
    let (_c2, session_cancel) = new_cancellation();
    let mut prompt = PromptState::Idle;
    let mut v1_in_flight = 0;
    let mut response = None;
    let mut context_window = ContextWindowState::default();
    let mut available_commands = Vec::new();

    let control_clone = control.clone();
    tokio::spawn(async move {
        tokio::time::sleep(Duration::from_millis(40)).await;
        let _ = control_clone
            .settle(RunTermination::Cancelled {
                policy: CancellationPolicy {
                    grace: Duration::from_secs(1),
                },
            })
            .await;
    });

    let err = compact_target(
        &mut CompactTarget {
            session: &cancelling.session,
            incoming: &mut cancelling.incoming,
            prompt: &mut prompt,
            v1_in_flight: &mut v1_in_flight,
            response: &mut response,
            context_window: &mut context_window,
            available_commands: &mut available_commands,
        },
        &events,
        &cancel,
        &session_cancel,
    )
    .await
    .unwrap_err();
    assert!(err.is_code(ErrorCode::Cancelled));
    assert!(prompt == PromptState::Idle);
    assert!(cancelling
        .logged_requests()
        .iter()
        .any(|req| req["method"] == "session/cancel"));
    assert_eq!(
        pipeline.checkpoint().await.messages[0].status,
        AgentMessageStatus::Cancelled
    );
}

const V1_OVERFLOW_FIXTURE_SCRIPT: &str = r#"
import json
import sys
import time
from pathlib import Path

log_path = Path(sys.argv[1])

def send(value):
    print(json.dumps({"jsonrpc": "2.0", **value}), flush=True)

def respond(req, result):
    send({"id": req["id"], "result": result})

def update(sid, upd):
    send({"method": "session/update", "params": {"sessionId": sid, "update": upd}})

for line in sys.stdin:
    req = json.loads(line)
    method = req.get("method")
    if method is None:
        continue
    params = req.get("params", {})
    with log_path.open("a", encoding="utf-8") as f:
        f.write(json.dumps({"method": method}) + "\n")
    if method == "initialize":
        respond(req, {
            "protocolVersion": 1,
            "agentCapabilities": {
                "promptCapabilities": {"embeddedContext": True},
                "sessionCapabilities": {}
            }
        })
    elif method == "session/new":
        sid = "v1-cmp-1"
        respond(req, {"sessionId": sid, "configOptions": []})
        update(sid, {
            "sessionUpdate": "available_commands_update",
            "availableCommands": [{"name": "compact", "description": "Compact context"}]
        })
    elif method == "session/prompt":
        time.sleep(0.15)
        respond(req, {"stopReason": "end_turn"})
    elif method == "session/cancel":
        pass
"#;

#[tokio::test]
async fn v1_compact_tracks_in_flight_prompts_across_overflow_and_recovers_on_v1_end() {
    let dir = TempDir::new("talos-v1-compact-test");
    let script = dir.path().join("v1_adapter.py");
    let log_path = dir.path().join("events.jsonl");
    let cwd = dir.path().join("workspace");
    std::fs::write(&script, V1_OVERFLOW_FIXTURE_SCRIPT).unwrap();
    std::fs::create_dir_all(&cwd).unwrap();

    let (op_control, _op_cancel) = new_cancellation();
    let launch = AcpAgentConfig::new("python3").args([
        script.to_string_lossy().into_owned(),
        log_path.to_string_lossy().into_owned(),
    ]);
    let connection =
        crate::connection::Connection::start_for_test(launch, true, false, &op_control)
            .await
            .unwrap();
    let handle = connection.handle().expect("v1 connection handle");
    let work: crate::connection::SessionWork = Default::default();
    let native = handle.create(&cwd, work, None).await.unwrap();
    let binding = crate::binding::Binding::new(cwd, native.session.session_id().to_string());
    let mut live = LiveSession::new(handle, binding, native, None);

    // Bridge native.incoming so we can inject Incoming::Overflow mid-compaction
    // while still forwarding the eventual Incoming::V1End from the V1 peer.
    let (tx, rx) = mpsc::channel(16);
    let tx_forward = tx.clone();
    let mut orig_rx = std::mem::replace(&mut live.native.incoming, rx);
    let forward = tokio::spawn(async move {
        while let Some(msg) = orig_rx.recv().await {
            if tx_forward.send(msg).await.is_err() {
                break;
            }
        }
    });

    // Wait for `session/new` Update(AvailableCommands) to propagate into native.incoming
    tokio::time::sleep(Duration::from_millis(50)).await;

    let (pipeline, events, _rx) = AgentEventPipeline::fresh(AgentTurnRef::new("s", "t-v1"));
    pipeline
        .record(AgentEventPayload::TurnStarted(AgentTurnStarted {}))
        .await
        .unwrap();
    let (_c1, cancel) = new_cancellation();
    let (_c2, session_cancel) = new_cancellation();

    // Inject Overflow cleanly right after `session/prompt` arrives in the V1 peer log.
    let log_clone = log_path.clone();
    let tx_overflow = tx.clone();
    tokio::spawn(async move {
        for _ in 0..100 {
            let text = std::fs::read_to_string(&log_clone).unwrap_or_default();
            if text.contains("session/prompt") {
                let _ = tx_overflow.send(Incoming::Overflow).await;
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    });

    let mut target = CompactTarget::from_live(&mut live);
    let err = compact_target(&mut target, &events, &cancel, &session_cancel)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ProviderUnavailable));
    assert_eq!(live.v1_in_flight, 1);
    assert!(live.prompt == PromptState::Active);

    // Poll until the V1 peer's delayed V1End response arrives and clears v1_in_flight.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(2);
    loop {
        if live.require_idle_prompt().is_ok() {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "V1End must drain cleanly when v1_in_flight was tracked during compaction"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert_eq!(live.v1_in_flight, 0);
    assert!(live.prompt == PromptState::Idle);

    forward.abort();
    let _ = op_control
        .settle(RunTermination::Cancelled {
            policy: CancellationPolicy {
                grace: Duration::from_secs(1),
            },
        })
        .await;
    let _ = connection.shutdown().await;
}
