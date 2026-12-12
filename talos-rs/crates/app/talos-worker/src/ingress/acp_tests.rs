//! Production Worker RPC/Lib, Harness and journal exercised with a real SDK process.
use super::*;
use agent_protocol::{AgentRunParams, AgentSessionContext};
use std::collections::BTreeMap;
use std::path::Path;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentPendingInput,
};
use talos_agent_provider_acp::{AcpProvider, AcpProviderParams};
use talos_types::{AgentUserContent, ExternalPermissionResponse, UserActionResponse};

struct Fixture {
    _home: tempfile::TempDir,
    journal: Arc<talos_agent_store::WorkerExecutionStore>,
    harness: Arc<dyn AgentHarness>,
    session: AgentSessionContext,
    workspace_base: std::path::PathBuf,
    log: std::path::PathBuf,
}

impl Fixture {
    async fn new() -> Self {
        let home = tempfile::tempdir().unwrap();
        let workspace_base = home.path().join("workspaces");
        let config = Config::default()
            .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().into()))
            .with_workspace_definition(WorkspaceDefinition::new("workspace-1", &workspace_base));
        let workspace = config
            .workspaces
            .resolve(&config.talos_paths(), "workspace-1", "user-1")
            .unwrap();
        tokio::fs::create_dir_all(&workspace.root).await.unwrap();
        tokio::fs::write(
            workspace.root.join("IDENTITY.md"),
            "Act as the isolated fixture identity.",
        )
        .await
        .unwrap();
        let log = home.path().join("native.jsonl");
        let provider = make_provider(home.path(), &log);
        let journal = Arc::new(
            talos_agent_store::WorkerExecutionStore::open(&home.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let harness = talos_agent::create_agent_harness(
            TEST_AGENT_ID.into(),
            provider.clone(),
            journal.clone(),
            Default::default(),
        );
        let mut session = session_params();
        session.workspace = workspace;
        Self {
            _home: home,
            journal,
            harness,
            session,
            workspace_base,
            log,
        }
    }

    fn params(&self, session_id: &str, turn_id: &str, text: &str) -> AgentRunParams {
        let identity = AgentTurnRef::new(session_id, turn_id);
        let mut params = run_params(identity.clone(), &format!("input-{turn_id}"));
        params.context.session = self.session.clone();
        params.context.session.session_id = session_id.into();
        params.context.model = None;
        params.context.model_selection.model_ref.provider = "fixture".into();
        params.context.model_selection.agent_options = Some(BTreeMap::new());
        params.context.model_selection.model_ref.id = "opaque-small".into();
        params.context.permission_mode = talos_types::UserPermissionMode::AskForApproval;
        params.input.blocks = vec![block(AgentUserContent::Text { text: text.into() })];
        params
    }

    fn methods(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap()
            .lines()
            .filter_map(|line| {
                serde_json::from_str::<serde_json::Value>(line).unwrap()["method"]
                    .as_str()
                    .map(str::to_owned)
            })
            .collect()
    }
}

fn make_provider(home: &Path, log: &Path) -> AcpProvider {
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agent/provider-acp/tests/fixtures/agent.py");
    AcpProvider::new(AcpProviderParams {
        provider_id: "fixture".into(),
        command: "python3".into(),
        args: vec![
            script.to_string_lossy().into_owned(),
            log.to_string_lossy().into_owned(),
        ],
        env: BTreeMap::new(),
        state_root: home.join("native-bindings"),
        attachment_reader: None,
        memory_reader: Arc::new(crate::workspace::UserWorkspaceMemoryService::new()),
    })
    .unwrap()
}

fn block(content: AgentUserContent) -> AgentMessageBlock {
    AgentMessageBlock {
        block_id: uuid::Uuid::new_v4().to_string(),
        status: AgentMessageBlockStatus::Completed,
        content: AgentMessageBlockContent::UserContent(content),
        started_at: 1,
        completed_at: Some(1),
    }
}

async fn invoke(
    client: &dyn AgentHarness,
    params: AgentRunParams,
) -> (Vec<AgentEvent>, AgentRunSettlement) {
    tokio::time::timeout(Duration::from_secs(20), async {
        let mut execution = client.start(params).await.unwrap();
        let mut events = execution.admission.events;
        execution.admission.permit.consume().await.unwrap();
        while let Some(event) = execution.events.recv().await {
            events.push(event);
        }
        let settlement = execution.settlement.recv().await.unwrap();
        let event = match &settlement {
            AgentRunSettlement::WaitingForInput { event, .. }
            | AgentRunSettlement::Finished { event, .. } => event,
        };
        events.push(event.clone());
        (events, settlement)
    })
    .await
    .expect("SDK-backed Worker Turn must terminate")
}

fn text(message: &AgentMessage) -> String {
    message
        .blocks
        .iter()
        .filter_map(|block| match &block.content {
            AgentMessageBlockContent::AssistantText(value) => Some(value.text.as_str()),
            _ => None,
        })
        .collect()
}

fn finished(settlement: AgentRunSettlement) {
    match settlement {
        AgentRunSettlement::Finished { result, .. } => result.unwrap(),
        _ => panic!("expected completed Turn"),
    }
}

#[tokio::test]
async fn acp_snapshot_is_canonical_through_worker_rpc_replay_and_history() {
    let fixture = Fixture::new().await;
    let (remote, adapter, _, _, stop, task) = server_with_binder(
        fixture.harness.clone(),
        None,
        Some(fixture.workspace_base.clone()),
    )
    .await;
    let params = fixture.params("session-1", "snapshot-turn", "snapshot");
    let identity = params.context.identity();
    let (events, settlement) = invoke(&remote, params.clone()).await;
    finished(settlement);
    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    assert_eq!(events, stored);
    assert!(stored
        .iter()
        .any(|event| matches!(event.payload, AgentEventPayload::MessageSnapshot(_))));
    let history = fixture
        .journal
        .history_messages(&identity, None, 20, 1_000_000)
        .await
        .unwrap();
    let answer = history
        .messages
        .iter()
        .find(|message| message.role == AgentMessageRole::Agent)
        .unwrap();
    assert_eq!(text(answer), "authoritative answer");
    let requests: Vec<serde_json::Value> = std::fs::read_to_string(&fixture.log)
        .unwrap()
        .lines()
        .map(|line| serde_json::from_str(line).unwrap())
        .collect();
    let prompt = requests
        .iter()
        .find(|request| request["method"] == "session/prompt")
        .unwrap();
    assert!(prompt["params"]["prompt"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Act as the isolated fixture identity."));
    let new_session = requests
        .iter()
        .find(|request| request["method"] == "session/new")
        .unwrap();
    assert_eq!(
        new_session["params"]["cwd"].as_str().unwrap(),
        fixture.session.workspace.root.to_str().unwrap()
    );
    let calls = fixture
        .methods()
        .iter()
        .filter(|method| *method == "session/prompt")
        .count();
    let (replayed, settlement) = invoke(&remote, params).await;
    finished(settlement);
    assert_eq!(replayed, stored);
    assert_eq!(
        fixture
            .methods()
            .iter()
            .filter(|method| *method == "session/prompt")
            .count(),
        calls
    );
    let local_auth = NodeAuth {
        node_id: "node-1".into(),
        token: "local-process-secret".into(),
    };
    adapter.install_local_auth(&local_auth).unwrap();
    let local = adapter
        .local_harness(
            TEST_AGENT_ID.into(),
            local_auth,
            uuid::Uuid::new_v4().to_string(),
        )
        .unwrap();
    let page = local
        .read_session_events(agent_protocol::AgentSessionEventsParams {
            session: fixture.session.clone(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    assert_eq!(page.events.len(), stored.len());
    remote.shutdown(Duration::from_secs(5)).await.unwrap();
    stop.cancel();
    task.await.unwrap();
}

#[tokio::test]
async fn acp_permission_waits_and_resumes_with_the_exact_native_option() {
    let fixture = Fixture::new().await;
    for (prompt, response, answer) in [
        (
            "permissions",
            UserActionResponse::ExternalPermission(ExternalPermissionResponse::SelectedOption {
                option_id: "allow-opaque".into(),
            }),
            "permission:allow-opaque",
        ),
        (
            "form",
            UserActionResponse::Question(talos_types::QuestionAnswer::SelectedOption {
                option_id: "r".into(),
            }),
            "color:r",
        ),
    ] {
        let mut params = fixture.params("session-1", prompt, prompt);
        let (events, settlement) = invoke(fixture.harness.as_ref(), params.clone()).await;
        assert!(
            matches!(settlement, AgentRunSettlement::WaitingForInput { .. }),
            "{events:?}"
        );
        let action_id = events
            .iter()
            .find_map(|event| match &event.payload {
                AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction { action }) => {
                    Some(action.action_id.clone())
                }
                _ => None,
            })
            .unwrap();
        params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
        params.input.message_id = format!("{prompt}-reply");
        params.input.blocks = vec![block(AgentUserContent::UserActionResponse {
            action_id,
            response,
        })];
        let (events, settlement) = invoke(fixture.harness.as_ref(), params).await;
        finished(settlement);
        assert!(events.iter().any(|event| matches!(&event.payload, AgentEventPayload::MessageCompleted(message) if text(message) == answer)));
    }
    let cancelled = fixture.params("session-1", "cancel-approval", "permissions");
    let identity = cancelled.context.identity();
    let (_, settlement) = invoke(fixture.harness.as_ref(), cancelled).await;
    assert!(matches!(
        settlement,
        AgentRunSettlement::WaitingForInput { .. }
    ));
    assert_eq!(
        fixture
            .harness
            .interrupt(AgentInterruptParams {
                agent_id: TEST_AGENT_ID.into(),
                identity: identity.clone(),
            })
            .await
            .unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    assert!(
        matches!(&stored.last().unwrap().payload, AgentEventPayload::TurnFailed(failure) if failure.error.code == ErrorCode::Cancelled)
    );
    let (_, settlement) = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-1", "after-approval-cancel", "fast"),
    )
    .await;
    finished(settlement);
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn acp_withdrawn_approval_expires_and_releases_the_session() {
    let fixture = Fixture::new().await;
    let mut params = fixture.params("session-1", "approval", "permissions");
    let (_, settlement) = invoke(fixture.harness.as_ref(), params.clone()).await;
    let AgentRunSettlement::WaitingForInput { event, .. } = settlement else {
        panic!("expected pending approval");
    };
    let AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction { action }) =
        event.payload
    else {
        panic!("expected a permission request");
    };

    // A round trip on the shared connection orders the Agent's withdrawal
    // before the late user reply without relying on a timer.
    let (_, settlement) = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-2", "barrier", "withdraw-approval"),
    )
    .await;
    finished(settlement);

    params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
    params.input.message_id = "late-reply".into();
    params.input.blocks = vec![block(AgentUserContent::UserActionResponse {
        action_id: action.action_id,
        response: UserActionResponse::ExternalPermission(
            ExternalPermissionResponse::SelectedOption {
                option_id: "allow-opaque".into(),
            },
        ),
    })];
    let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
    let AgentRunSettlement::Finished { result, .. } = settlement else {
        panic!("a withdrawn approval must terminate the Turn");
    };
    assert!(result.unwrap_err().is_code(ErrorCode::ResourceExpired));

    let (_, settlement) = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-1", "after-withdrawal", "fast"),
    )
    .await;
    finished(settlement);
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn acp_shared_connection_survives_session_close_and_native_restart_resume() {
    let fixture = Fixture::new().await;
    for (session, turn, input) in [
        ("session-1", "first", "before-echo"),
        ("session-2", "second", "fast"),
    ] {
        let (_, result) = invoke(
            fixture.harness.as_ref(),
            fixture.params(session, turn, input),
        )
        .await;
        finished(result);
    }
    let state = fixture
        .journal
        .execution_state(&fixture.session)
        .await
        .unwrap()
        .unwrap();
    fixture
        .harness
        .close_session(fixture.session.clone(), state.history_cursor)
        .await
        .unwrap();
    let (_, result) = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-2", "third", "still running"),
    )
    .await;
    finished(result);
    assert_eq!(
        fixture
            .methods()
            .iter()
            .filter(|method| *method == "initialize")
            .count(),
        1
    );
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
    let provider = make_provider(fixture._home.path(), &fixture.log);
    let reopened = talos_agent::create_agent_harness(
        TEST_AGENT_ID.into(),
        provider,
        fixture.journal.clone(),
        Default::default(),
    );
    let (_, result) = invoke(
        reopened.as_ref(),
        fixture.params("session-1", "resumed", "after restart"),
    )
    .await;
    finished(result);
    assert!(fixture
        .methods()
        .iter()
        .any(|method| method == "session/resume"));
    reopened.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn acp_cancellation_leaves_other_sessions_and_the_connection_usable() {
    let fixture = Fixture::new().await;
    let params = fixture.params("session-1", "cancel-turn", "before-echo-cancel");
    let identity = params.context.identity();
    let mut execution = fixture.harness.start(params).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let event = execution.events.recv().await.unwrap();
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .expect("native prompt must start before cancellation");
    let (_, result) = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-2", "parallel", "fast"),
    )
    .await;
    finished(result);
    let outcome = fixture
        .harness
        .interrupt(AgentInterruptParams {
            agent_id: TEST_AGENT_ID.into(),
            identity,
        })
        .await
        .unwrap();
    assert_eq!(outcome, AgentInterruptOutcome::Cancelled);
    while execution.events.recv().await.is_some() {}
    match execution.settlement.recv().await.unwrap() {
        AgentRunSettlement::Finished { result, .. } => {
            assert!(result.unwrap_err().is_code(ErrorCode::Cancelled))
        }
        _ => panic!("cancelled Turn must finish"),
    }
    let (_, result) = invoke(
        fixture.harness.as_ref(),
        fixture.params("session-1", "after-cancel", "fast"),
    )
    .await;
    finished(result);
    assert_eq!(
        fixture
            .methods()
            .iter()
            .filter(|method| *method == "initialize")
            .count(),
        1
    );
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn native_replay_and_exact_fork_preserve_the_canonical_journal() {
    use talos_types::{SessionActivityAction, SessionActivityResponse};
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    let params = fixture.params("session-1", "source-turn", "snapshot");
    let identity = params.context.identity();
    let (events, settlement) = invoke(harness, params).await;
    finished(settlement);
    let SessionActivityResponse::NativeHistory { messages } = harness
        .session_activity(
            fixture.session.clone(),
            SessionActivityAction::NativeHistory,
        )
        .await
        .unwrap()
    else {
        panic!("expected native history")
    };
    assert_eq!(messages.len(), 301);
    assert_eq!(messages[0].text, "authoritative answer");
    assert_eq!(
        fixture.journal.turn_events(&identity).await.unwrap(),
        events
    );
    let target = fixture.params("forked", "next-turn", "fast");
    harness
        .fork_session_history(agent_protocol::AgentSessionForkParams {
            source: fixture.session.clone(),
            target: target.context.session.clone(),
            at_turn_id: "source-turn".into(),
        })
        .await
        .unwrap();
    finished(invoke(harness, target).await.1);
    let log = std::fs::read_to_string(&fixture.log).unwrap();
    let calls = log
        .lines()
        .map(|line| serde_json::from_str::<serde_json::Value>(line).unwrap())
        .collect::<Vec<_>>();
    let fork = calls
        .iter()
        .find(|call| call["method"] == "session/fork")
        .unwrap();
    assert_eq!(fork["params"]["cursorId"], "after-output-1");
    assert_eq!(calls.last().unwrap()["params"]["sessionId"], "native-2");
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn session_background_output_and_cancellation_survive_turn_settlement() {
    use talos_types::{
        AgentWorkKind, SessionActivityAction as Action, SessionActivityResponse as Response,
        TalosContentItem,
    };
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    let (events, settlement) =
        invoke(harness, fixture.params("session-1", "start", "background")).await;
    finished(settlement);
    let activity = |action| harness.session_activity(fixture.session.clone(), action);
    let metrics = fixture
        .journal
        .history_metrics(&events[0].identity)
        .await
        .unwrap();
    assert_eq!(metrics.usage.total_tokens, 10);
    let Response::AccountStatus { status } = activity(Action::AccountStatus).await.unwrap() else {
        panic!()
    };
    assert_eq!(
        status.authentication,
        Some(talos_types::AgentAuthenticationState::Authenticated)
    );
    assert_eq!(status.quota.unwrap()[0].meters[0].used_percent, Some(36.5));
    let Response::BackgroundWork { items } = activity(Action::BackgroundWork).await.unwrap() else {
        panic!()
    };
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item.cancellable), "{items:?}");
    let Response::CancelWork { item } = activity(Action::CancelWork {
        kind: AgentWorkKind::Terminal,
        id: "term-1".into(),
    })
    .await
    .unwrap() else {
        panic!()
    };
    assert!(
        matches!(item.output.first(), Some(TalosContentItem::BashOutput {stdout, ..}) if stdout=="ab"),
        "{item:?}"
    );
    let Response::BackgroundWork { items } = activity(Action::BackgroundWork).await.unwrap() else {
        panic!()
    };
    assert!(items
        .iter()
        .any(|item| item.id == "job-1" && item.cancellable));
    activity(Action::CancelWork {
        kind: AgentWorkKind::Tool,
        id: "job-1".into(),
    })
    .await
    .unwrap();
    assert!(!fixture.methods().iter().any(|m| m == "session/cancel"));
    finished(
        invoke(harness, fixture.params("session-1", "continue", "fast"))
            .await
            .1,
    );
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn inspecting_a_restarted_session_does_not_restore_its_lost_approval() {
    let fixture = Fixture::new().await;
    let params = fixture.params("session-1", "approval", "permissions");
    let identity = params.context.identity();
    let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
    assert!(matches!(
        settlement,
        AgentRunSettlement::WaitingForInput { .. }
    ));
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();

    let reopened = talos_agent::create_agent_harness(
        TEST_AGENT_ID.into(),
        make_provider(fixture._home.path(), &fixture.log),
        fixture.journal.clone(),
        Default::default(),
    );
    reopened
        .session_activity(
            fixture.session.clone(),
            talos_types::SessionActivityAction::AccountStatus,
        )
        .await
        .unwrap();
    assert_eq!(
        reopened
            .interrupt(AgentInterruptParams {
                agent_id: TEST_AGENT_ID.into(),
                identity
            })
            .await
            .unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    finished(
        invoke(
            reopened.as_ref(),
            fixture.params("session-1", "next", "fast"),
        )
        .await
        .1,
    );
    reopened.shutdown(Duration::from_secs(5)).await.unwrap();
}
