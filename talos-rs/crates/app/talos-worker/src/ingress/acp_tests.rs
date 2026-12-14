//! Production Worker RPC/Lib, Harness and journal exercised with a real SDK process.
use super::*;
use agent_protocol::{AgentInterruptParams, AgentRunParams, AgentSessionContext};
use std::collections::BTreeMap;
use std::path::Path;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentPendingInput,
};
use talos_agent_provider_acp::{AcpProvider, AcpProviderParams};
use talos_types::{
    AgentUserContent, ExternalPermissionResponse, UserActionResponse, UserPermissionMode,
};

#[path = "acp_capability_tests.rs"]
mod capability;
#[path = "acp_file_tests.rs"]
mod files;
#[path = "acp_replay_tests.rs"]
mod replay;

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
        Self::with_fixture("agent.py").await
    }

    async fn with_fixture(script: &str) -> Self {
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
        let provider = make_provider(home.path(), &log, script);
        let journal = Arc::new(
            talos_agent_store::WorkerExecutionStore::open(&home.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let harness = talos_agent::create_agent_harness(
            TEST_AGENT_ID.into(),
            provider.clone(),
            journal.clone(),
            talos_agent::AgentHarnessServices {
                generate_title: Some(crate::session_title::retained(
                    journal.clone(),
                    provider.title_generator(),
                )),
                ..Default::default()
            },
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
        params.context.permission_mode = None;
        params.input.blocks = vec![block(AgentUserContent::Text { text: text.into() })];
        params
    }

    fn requests(&self) -> Vec<serde_json::Value> {
        std::fs::read_to_string(&self.log)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect()
    }

    fn methods(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter_map(|call| call["method"].as_str().map(str::to_owned))
            .collect()
    }
}

fn prompt_blocks(calls: &[serde_json::Value]) -> Vec<&[serde_json::Value]> {
    calls
        .iter()
        .filter(|c| c["method"] == "session/prompt")
        .map(|c| c["params"]["prompt"].as_array().unwrap().as_slice())
        .collect()
}

fn make_provider(home: &Path, log: &Path, script: &str) -> AcpProvider {
    let create = if script == "agy.py" {
        AcpProvider::with_v1_fallback
    } else {
        AcpProvider::new
    };
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agent/provider-acp/tests/fixtures")
        .join(script);
    let params = AcpProviderParams {
        provider_id: "fixture".into(),
        command: "python3".into(),
        args: vec![
            script.to_string_lossy().into_owned(),
            log.to_string_lossy().into_owned(),
        ],
        env: BTreeMap::new(),
        state_root: home.join("native-bindings"),
        file_limits: Default::default(),
        save_file: Arc::new({
            let saved = home.join("saved");
            move |context, file, mime| {
                assert_eq!(context.session_id, "session-1");
                let path = saved.join(&file.filename);
                Box::pin(async move {
                    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                    std::fs::File::create_new(&path).expect("save each artifact once");
                    std::fs::write(path, &file.bytes).unwrap();
                    Ok(talos_types::FileInfo {
                        file_id: format!("saved-{}", file.filename),
                        original_filename: file.filename,
                        scope: talos_types::FileScope::Personal,
                        mime_type: mime,
                        size_bytes: file.bytes.len() as u64,
                        tags: vec![],
                        metadata: Default::default(),
                        created_at: 1,
                        updated_at: 1,
                    })
                })
            }
        }),
        attachment_reader: Arc::new(|_| panic!("unexpected file access")),
        memory_reader: Arc::new(crate::workspace::UserWorkspaceMemoryService::new()),
    };
    create(
        params,
        talos_agent_provider_acp::PermissionMapping::Modes(&[
            (UserPermissionMode::AskForApproval, "default"),
            (UserPermissionMode::ApproveForMe, "auto"),
        ]),
    )
    .unwrap()
    .with_terminal_stop_grace(Duration::ZERO)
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
    let (remote, adapter, server) = serve(
        tempfile::tempdir().unwrap(),
        fixture.harness.clone(),
        None,
        fixture.workspace_base.clone(),
    )
    .await;
    let params = fixture.params("session-1", "snapshot-turn", "snapshot");
    let identity = params.context.identity();
    let (events, settlement) = invoke(&remote, params.clone()).await;
    finished(settlement);
    let mut request = agent_protocol::AgentSessionTitleParams {
        session: params.context.session.clone(),
        identity: identity.clone(),
        mode: agent_protocol::AgentSessionTitleMode::Generate,
    };
    let title = remote
        .generate_session_title(request.clone())
        .await
        .unwrap();
    assert_eq!(
        title,
        Some(agent_protocol::AgentSessionTitleResult {
            outcome: agent_protocol::AgentSessionTitleOutcome::Generated {
                title: "Native snapshot".into()
            },
            model_usage: None,
        })
    );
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
    let requests = fixture.requests();
    let prompts = prompt_blocks(&requests);
    assert_eq!(prompts[0].len(), 1);
    let new_session = requests
        .iter()
        .find(|request| request["method"] == "session/new")
        .unwrap();
    let system = &new_session["params"]["systemPrompt"];
    assert_eq!(system["mode"], "append");
    assert!(system["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Act as the isolated fixture identity."));
    assert_eq!(
        new_session["params"]["cwd"].as_str().unwrap(),
        fixture.session.workspace.root.to_str().unwrap()
    );
    let (replayed, settlement) = invoke(&remote, params).await;
    finished(settlement);
    assert_eq!(replayed, stored);
    assert_eq!(prompt_blocks(&fixture.requests()), prompts);
    let local_auth = NodeAuth {
        node_id: "node-1".into(),
        token: "local-process-secret".into(),
    };
    adapter.execution().install_local_auth(&local_auth).unwrap();
    let local = adapter
        .execution()
        .local_harness(
            TEST_AGENT_ID.into(),
            local_auth,
            uuid::Uuid::new_v4().to_string(),
            Arc::new(|_, _| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) })),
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
    request.mode = agent_protocol::AgentSessionTitleMode::ReadRetained;
    assert_eq!(local.generate_session_title(request).await.unwrap(), title);
    remote.shutdown(Duration::from_secs(5)).await.unwrap();
    server.close().await;
}

#[tokio::test]
async fn acp_mode_fallback_fails_before_sending_the_prompt() {
    let fixture = Fixture::new().await;
    let mut params = fixture.params("session-1", "mode-fallback", "must not run");
    params.context.permission_mode = Some(UserPermissionMode::ApproveForMe);
    let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
    assert!(
        matches!(settlement, AgentRunSettlement::Finished { result: Err(error), .. }
        if error.is_code(ErrorCode::InvalidRequest))
    );
    let methods = fixture.methods();
    assert!(methods.iter().any(|m| m == "session/set_config_option"));
    assert!(!methods.iter().any(|m| m == "session/prompt"));
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn acp_permission_waits_and_resumes_with_the_exact_native_option() {
    check_permission(Fixture::new().await, true).await;
}

#[tokio::test]
async fn agy_v1_does_not_substitute_accept_edits_for_full_access() {
    let fixture = Fixture::with_fixture("agy.py").await;
    let mut params = fixture.params("session-1", "full", "must not run");
    params.context.permission_mode = Some(UserPermissionMode::FullAccess);
    let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
    assert!(
        matches!(settlement, AgentRunSettlement::Finished { result: Err(error), .. }
        if error.is_code(ErrorCode::InvalidRequest))
    );
    assert!(!fixture.methods().iter().any(|m| m == "session/prompt"));
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn agy_v1_permission_and_waiting_cancellation() {
    check_permission(Fixture::with_fixture("agy.py").await, false).await;
}

async fn check_permission(fixture: Fixture, v2: bool) {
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
        if prompt == "form" && !v2 {
            continue;
        }
        let mut params = fixture.params("session-1", prompt, prompt);
        let (events, settlement) = invoke(fixture.harness.as_ref(), params.clone()).await;
        assert!(
            matches!(settlement, AgentRunSettlement::WaitingForInput { .. }),
            "{events:?}"
        );
        let action = events
            .iter()
            .find_map(|event| match &event.payload {
                AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction { action }) => {
                    Some(action)
                }
                _ => None,
            })
            .unwrap();
        let preview = if v2 {
            None
        } else {
            let talos_types::UserActionParams::ExternalPermission(request) = &action.params else {
                panic!("expected a V1 edit approval");
            };
            let preview = request.description.as_deref().unwrap();
            assert!(
                preview.contains("+++ /project/config") && preview.contains("-flag=off\n+flag=on")
            );
            assert!(preview.contains("+++ /project/notes") && preview.contains("+enabled"));
            Some(preview)
        };
        params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
        params.input.message_id = format!("{prompt}-reply");
        params.input.blocks = vec![block(AgentUserContent::UserActionResponse {
            action_id: action.action_id.clone(),
            response,
        })];
        let (events, settlement) = invoke(fixture.harness.as_ref(), params).await;
        finished(settlement);
        assert!(events.iter().any(|event| matches!(&event.payload, AgentEventPayload::MessageCompleted(message) if text(message) == answer)));
        if let Some(preview) = preview {
            use talos_types::TalosContentItem::{Diff, Text};
            let output = events
                .iter()
                .find_map(|event| {
                    let AgentEventPayload::MessageCompleted(message) = &event.payload else {
                        return None;
                    };
                    message
                        .blocks
                        .iter()
                        .find_map(|block| match &block.content {
                            AgentMessageBlockContent::ToolResult(result) => {
                                Some(result.content.as_slice())
                            }
                            _ => None,
                        })
                })
                .unwrap();
            let [Diff { files }, Text { text }, Diff { files: added }, Text { text: new }] = output
            else {
                panic!("expected the approved changes, got {output:?}");
            };
            assert_eq!(files[0].path, "/project/config");
            assert_eq!(added[0].path, "/project/notes");
            assert_eq!(format!("{text}{new}"), preview);
        }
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
    let harness = fixture.harness.as_ref();
    let mut params = fixture.params("session-1", "approval", "permissions");
    let (_, settlement) = invoke(harness, params.clone()).await;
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
    let withdraw = fixture.params("session-2", "barrier", "withdraw-approval");
    finished(invoke(harness, withdraw).await.1);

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
    let identity = params.context.identity();
    assert!(matches!(
        harness.start(params).await,
        Err(error) if error.is_code(ErrorCode::InvalidRequest)
    ));
    harness
        .interrupt(AgentInterruptParams {
            agent_id: TEST_AGENT_ID.into(),
            identity,
        })
        .await
        .unwrap();

    let next = fixture.params("session-1", "after-withdrawal", "fast");
    finished(invoke(harness, next).await.1);
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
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
        .close_session(fixture.session.clone(), state.history_cursor.clone())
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
    let provider = make_provider(fixture._home.path(), &fixture.log, "agent.py");
    let reopened = talos_agent::create_agent_harness(
        TEST_AGENT_ID.into(),
        provider,
        fixture.journal.clone(),
        Default::default(),
    );
    // Cold close preserves a binding. Retirement clears the other one locally.
    let before = fixture.methods();
    reopened
        .close_session(fixture.session.clone(), state.history_cursor)
        .await
        .unwrap();
    let other = AgentSessionContext {
        session_id: "session-2".into(),
        ..fixture.session.clone()
    };
    let state = fixture
        .journal
        .execution_state(&other)
        .await
        .unwrap()
        .unwrap();
    reopened
        .retire_session(other, state.history_cursor)
        .await
        .unwrap();
    assert_eq!(fixture.methods(), before);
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

    // Another Worker can clear the same home while this handle is idle.
    let peer = talos_agent::create_agent_harness(
        TEST_AGENT_ID.into(),
        make_provider(fixture._home.path(), &fixture.log, "agent.py"),
        fixture.journal.clone(),
        Default::default(),
    );
    let cursor = peer
        .read_session_execution_state(fixture.session.clone())
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    peer.clear_session(fixture.session.clone(), cursor)
        .await
        .unwrap();
    peer.shutdown(Duration::from_secs(5)).await.unwrap();
    let before = fixture.methods().len();
    let mut next = fixture.params("session-1", "after-clear", "new conversation");
    next.context.history_cursor = Some(
        reopened
            .read_session_execution_state(fixture.session.clone())
            .await
            .unwrap()
            .unwrap()
            .history_cursor,
    );
    finished(invoke(reopened.as_ref(), next).await.1);
    assert_eq!(
        fixture.methods()[before..]
            .iter()
            .filter(|m| *m == "session/new")
            .count(),
        1
    );
    reopened.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn acp_cancellation_leaves_other_sessions_and_the_connection_usable() {
    check_cancellation(Fixture::new().await).await;
}

#[tokio::test]
async fn agy_v1_cancel_is_scoped_to_the_active_prompt() {
    check_cancellation(Fixture::with_fixture("agy.py").await).await;
}

async fn check_cancellation(fixture: Fixture) {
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
    let before = fixture.methods();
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
    assert!(!fixture.methods()[before.len()..]
        .iter()
        .any(|m| m == "initialize"));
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
    assert!(matches!(
        harness.session_activity(fixture.session.clone(), SessionActivityAction::BackgroundWork).await.unwrap(),
        SessionActivityResponse::BackgroundWork {items} if items.is_empty()
    ));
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
    let calls = fixture.requests();
    let fork = calls
        .iter()
        .find(|call| call["method"] == "session/fork")
        .unwrap();
    assert_eq!(fork["params"]["cursorId"], "after-output-1");
    assert!(fork["params"].get("systemPrompt").is_none());
    let resume = calls
        .iter()
        .find(|call| {
            call["method"] == "session/resume" && call["params"]["sessionId"] == "native-2"
        })
        .unwrap();
    assert!(resume["params"]["systemPrompt"]["content"][0]["text"]
        .as_str()
        .unwrap()
        .contains("Act as the isolated fixture identity."));
    assert_eq!(calls.last().unwrap()["params"]["sessionId"], "native-2");
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn worktree_binding_blocks_new_native_forks_but_preserves_retries() {
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    let mut params = fixture.params("session-1", "source", "snapshot");
    let checkout = fixture._home.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    params.context.working_directory = Some(checkout.clone());
    finished(invoke(harness, params).await.1);
    let mut fork = agent_protocol::AgentSessionForkParams {
        source: fixture.session.clone(),
        target: fixture.params("first", "next", "fast").context.session,
        at_turn_id: "source".into(),
    };
    let cutoff = harness.fork_session_history(fork.clone()).await.unwrap();
    let before = fixture.methods();

    // The source acquired a Worker-owned checkout after the first Fork committed.
    let binding = talos_types::SessionWorktreeBinding {
        checkout_root: checkout,
        git_directory: fixture._home.path().join(".git/worktrees/checkout"),
        git_common_directory: fixture._home.path().join(".git"),
    };
    let source = &fork.source;
    let journal = &fixture.journal;
    journal
        .claim_worktree(&source.workspace.user_id, &source.session_id, &binding)
        .await
        .unwrap();
    let retry = harness.fork_session_history(fork.clone()).await.unwrap();
    assert_eq!(retry, cutoff);
    fork.target.session_id = "blocked".into();
    assert!(harness
        .fork_session_history(fork)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert_eq!(fixture.methods(), before);
    assert!(journal.session_scope("blocked").await.unwrap().is_none());
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn oversized_native_preview_closes_replay_but_preserves_exact_fork() {
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    let params = fixture.params("session-1", "source", "large-history");
    finished(invoke(harness, params).await.1);
    let preview = harness
        .session_activity(
            fixture.session.clone(),
            talos_types::SessionActivityAction::NativeHistory,
        )
        .await;
    assert!(preview.is_err_and(|error| error.is_code(ErrorCode::InvalidRequest)));
    assert_eq!(fixture.methods().last().unwrap(), "session/close");
    harness
        .fork_session_history(agent_protocol::AgentSessionForkParams {
            source: fixture.session.clone(),
            target: fixture.params("forked", "next", "fast").context.session,
            at_turn_id: "source".into(),
        })
        .await
        .unwrap();
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn background_read_resumes_the_bound_session_without_repeating_the_prompt() {
    use talos_types::{
        AgentWorkKind, SessionActivityAction as Action, SessionActivityResponse as Response,
    };
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    let params = fixture.params("session-1", "start", "watch");
    finished(invoke(harness, params).await.1);
    let cursor = fixture
        .journal
        .execution_state(&fixture.session)
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    harness
        .close_session(fixture.session.clone(), cursor)
        .await
        .unwrap();
    let activity = |action| harness.session_activity(fixture.session.clone(), action);
    let Response::BackgroundWork { items } = activity(Action::BackgroundWork).await.unwrap() else {
        panic!()
    };
    assert!(matches!(items.as_slice(), [job] if job.id == "job-1" && job.cancellable));
    activity(Action::CancelWork {
        kind: AgentWorkKind::Tool,
        id: "job-1".into(),
    })
    .await
    .unwrap();
    assert_eq!(prompt_blocks(&fixture.requests()).len(), 1);
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn lost_terminal_is_unknown_after_resume_and_cannot_be_stopped() {
    use talos_types::{
        AgentWorkKind, SessionActivityAction as Action, SessionActivityResponse as Response,
    };
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    finished(
        invoke(harness, fixture.params("session-1", "start", "background"))
            .await
            .1,
    );
    let _ = invoke(
        harness,
        fixture.params("session-2", "disconnect", "disconnect"),
    )
    .await;
    let activity = |action| harness.session_activity(fixture.session.clone(), action);
    let Response::BackgroundWork { items } = activity(Action::BackgroundWork).await.unwrap() else {
        panic!()
    };
    let terminal = items.iter().find(|item| item.id == "term-1").unwrap();
    assert!(terminal.status.is_none() && !terminal.cancellable);
    assert!(activity(Action::CancelWork {
        kind: AgentWorkKind::Terminal,
        id: "term-1".into()
    })
    .await
    .is_err());
    assert!(!fixture.methods().iter().any(|m| m == "terminal/cancel"));
    finished(
        invoke(harness, fixture.params("session-1", "again", "background"))
            .await
            .1,
    );
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
    assert!(fixture
        .methods()
        .ends_with(&["terminal/cancel".into(), "session/close".into()]));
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
        make_provider(fixture._home.path(), &fixture.log, "agent.py"),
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

#[tokio::test]
async fn agy_v1_rejects_dynamic_input_without_recording_or_stopping_the_prompt() {
    let fixture = Fixture::with_fixture("agy.py").await;
    let params = fixture.params("session-1", "running", "hold-input");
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
    .expect("V1 prompt started");
    let mut input = input_params(&identity, "rejected");
    input.input.blocks = vec![block(AgentUserContent::Text {
        text: "another question".into(),
    })];
    let err = fixture
        .harness
        .submit_input(input)
        .await
        .err()
        .expect("V1 cannot accept live input");
    assert!(err.is_code(ErrorCode::InvalidRequest));
    let err = fixture
        .harness
        .session_activity(
            fixture.session.clone(),
            talos_types::SessionActivityAction::NativeHistory,
        )
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::ActiveTurnRunning));
    finished(
        invoke(
            fixture.harness.as_ref(),
            fixture.params("session-2", "release", "finish-input"),
        )
        .await
        .1,
    );
    while execution.events.recv().await.is_some() {}
    finished(execution.settlement.recv().await.unwrap());
    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    assert!(!stored.iter().any(|event| matches!(&event.payload,
        AgentEventPayload::MessageCompleted(message) if message.message_id == "rejected")));
    assert!(!fixture
        .methods()
        .iter()
        .any(|method| method == "session/cancel"));
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn agy_v1_streams_before_prompt_completion_and_loads_without_echoing_history() {
    use talos_types::{SessionActivityAction, SessionActivityResponse};
    let fixture = Fixture::with_fixture("agy.py").await;
    let catalog = fixture
        .harness
        .model_catalog(fixture.session.workspace.clone())
        .await
        .unwrap()
        .unwrap();
    let capabilities = catalog.agent_capabilities.unwrap();
    assert!(capabilities.native_history && capabilities.account_status);
    assert!(!capabilities.dynamic_input && !capabilities.background_work);
    for turn in ["first", "next"] {
        let mut params = fixture.params("session-1", turn, turn);
        if turn == "first" {
            params.context.permission_mode = Some(UserPermissionMode::ApproveForMe);
            params.context.model_selection.model_ref.id.clear();
        }
        let (events, settlement) = invoke(fixture.harness.as_ref(), params).await;
        finished(settlement);
        let replies: Vec<_> = events
            .iter()
            .filter_map(|e| match &e.payload {
                AgentEventPayload::MessageCompleted(m) if m.role == AgentMessageRole::Agent => {
                    Some(text(m))
                }
                _ => None,
            })
            .collect();
        assert_eq!(replies, [format!("answer:{turn}")]);
        if turn == "first" {
            let title = fixture
                .harness
                .generate_session_title(agent_protocol::AgentSessionTitleParams {
                    session: fixture.session.clone(),
                    identity: AgentTurnRef::new("session-1", turn),
                    mode: agent_protocol::AgentSessionTitleMode::Generate,
                })
                .await
                .unwrap()
                .unwrap();
            assert_eq!(
                title.outcome,
                agent_protocol::AgentSessionTitleOutcome::Generated {
                    title: "first".into()
                }
            );
            let SessionActivityResponse::AccountStatus { status } = fixture
                .harness
                .session_activity(
                    fixture.session.clone(),
                    SessionActivityAction::AccountStatus,
                )
                .await
                .unwrap()
            else {
                panic!("expected account status")
            };
            assert_eq!(
                status.authentication,
                Some(talos_types::AgentAuthenticationState::Authenticated)
            );
            let SessionActivityResponse::NativeHistory { messages } = fixture
                .harness
                .session_activity(
                    fixture.session.clone(),
                    SessionActivityAction::NativeHistory,
                )
                .await
                .unwrap()
            else {
                panic!("expected history")
            };
            assert_eq!(
                messages.iter().map(|m| m.text.as_str()).collect::<Vec<_>>(),
                ["prior answer", "question", "current answer"]
            );
        }
    }
    let calls = fixture.requests();
    assert_eq!(
        calls
            .iter()
            .filter(|c| c["method"] == "session/new")
            .count(),
        1
    );
    let prompts = prompt_blocks(&calls);
    let first = prompts[0];
    assert_eq!(first[0]["text"], "first");
    assert!(first[1]["resource"]["text"]
        .as_str()
        .unwrap()
        .contains("Act as the isolated fixture identity."));
    assert_eq!(prompts[1].len(), 1);
    fixture
        .harness
        .shutdown(Duration::from_secs(5))
        .await
        .unwrap();
}

#[tokio::test]
async fn v1_fork_requires_an_exact_still_authorized_turn_boundary() {
    let fixture = Fixture::with_fixture("agy.py").await;
    let harness = fixture.harness.as_ref();
    for turn in ["anonymous", "exact", "revoked", "latest"] {
        finished(
            invoke(harness, fixture.params("session-1", turn, turn))
                .await
                .1,
        );
    }
    let target = fixture.params("forked", "next-turn", "next");
    let fork = |turn: &str| {
        harness.fork_session_history(agent_protocol::AgentSessionForkParams {
            source: fixture.session.clone(),
            target: target.context.session.clone(),
            at_turn_id: turn.into(),
        })
    };
    for turn in ["anonymous", "revoked"] {
        assert!(fork(turn)
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
    fork("exact").await.unwrap();
    finished(invoke(harness, target).await.1);
    let calls = std::fs::read_to_string(&fixture.log).unwrap();
    let request = serde_json::from_str::<serde_json::Value>(calls.lines().last().unwrap()).unwrap();
    assert_eq!(request["params"]["sessionId"], "child");
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}
