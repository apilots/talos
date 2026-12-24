//! Production execution Harness and journal exercised with a real SDK process.
use super::ExecutionEngine;
use crate::turn_test_support::{
    input_params, interrupt_params, run_params, session_params, TEST_AGENT_ID,
};
use agent_protocol::{
    AgentHarness, AgentInterruptParams, AgentProgressEventReceiver, AgentRunParams,
    AgentRunSettlementReceiver, AgentSessionContext, SessionHistoryCursor,
};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;
use talos_agent::AgentRunSettlement;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentInterruptOutcome, AgentMessage, AgentMessageBlock,
    AgentMessageBlockContent, AgentMessageBlockStatus, AgentMessageRole, AgentPendingInput,
    AgentTurnRef,
};
use talos_agent_provider_acp::{AcpProvider, AcpProviderParams};
use talos_config::{Config, TalosPaths, WorkspaceDefinition};
use talos_error::ErrorCode;
use talos_types::{
    AgentUserContent, ExternalPermissionResponse, UserActionResponse, UserPermissionMode,
};

use crate::agent::native_bindings::SqliteAcpBindingStore;
use talos_store::SqliteExecutionStore;

type Store = Arc<SqliteExecutionStore>;

async fn drain_finished(
    mut events: AgentProgressEventReceiver,
    settlement: AgentRunSettlementReceiver,
) -> Result<(), talos_error::TalosError> {
    while events.recv().await.is_some() {}
    match settlement.recv().await.unwrap() {
        AgentRunSettlement::Finished { result, .. } => result,
        _ => panic!("expected finished settlement"),
    }
}

#[path = "acp_capability_tests.rs"]
mod capability;
#[path = "acp_file_tests.rs"]
mod files;
#[path = "acp_isolation_tests.rs"]
mod isolation;
#[path = "acp_replay_tests.rs"]
mod replay;

struct Fixture {
    _home: tempfile::TempDir,
    journal: Store,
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
        Self::with_provider(|home, log, j| make_provider(home, log, j, script)).await
    }

    async fn ordinary(script: &str) -> Self {
        Self::with_binding(None, |home, log, j| make_provider(home, log, j, script)).await
    }

    async fn with_provider(setup: impl FnOnce(&Path, &Path, Store) -> AcpProvider) -> Self {
        Self::with_binding(Some(TEST_AGENT_ID), setup).await
    }

    async fn with_binding(
        bound_agent_id: Option<&str>,
        setup: impl FnOnce(&Path, &Path, Store) -> AcpProvider,
    ) -> Self {
        let home = tempfile::tempdir().unwrap();
        let workspace_base = home.path().join("workspaces");
        let config = Config::default()
            .with_runtime_paths(TalosPaths::from_home(home.path().into()))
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
        let db = home.path().join("execution.sqlite");
        let journal = Arc::new(SqliteExecutionStore::open(&db).await.unwrap());
        let provider = setup(home.path(), &log, journal.clone());
        let harness = crate::create_agent_harness(
            talos_types::AgentProviderKind::Kernel,
            bound_agent_id,
            provider.clone(),
            journal.clone(),
            talos_agent::AgentHarnessServices {
                generate_title: Some(crate::agent::session_title::retained(
                    journal.clone(),
                    provider.title_generator(),
                )),
                ..Default::default()
            },
        );
        let mut session = session_params();
        session.bound_agent_id = bound_agent_id.map(str::to_owned);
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
        match std::fs::read_to_string(&self.log) {
            Ok(content) => content
                .lines()
                .map(|line| serde_json::from_str(line).unwrap())
                .collect(),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Vec::new(),
            Err(error) => panic!("failed reading {}: {error}", self.log.display()),
        }
    }

    fn methods(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter_map(|call| call["method"].as_str().map(str::to_owned))
            .collect()
    }

    fn method_count(&self, method: &str) -> usize {
        self.methods().iter().filter(|m| *m == method).count()
    }

    async fn run_ok(&self, session: &str, turn: &str, text: &str) -> Vec<AgentEvent> {
        let (events, settlement) =
            invoke(self.harness.as_ref(), self.params(session, turn, text)).await;
        finished(settlement);
        events
    }

    async fn shutdown(&self) {
        shutdown_harness(self.harness.as_ref()).await;
    }

    async fn cursor(&self, session: &AgentSessionContext) -> SessionHistoryCursor {
        self.journal
            .execution_state(session)
            .await
            .unwrap()
            .unwrap()
            .history_cursor
    }

    fn reopen(&self) -> Arc<dyn AgentHarness> {
        let provider = make_provider(
            self._home.path(),
            &self.log,
            self.journal.clone(),
            "agent.py",
        );
        crate::create_agent_harness(
            self.session.provider_kind,
            self.session.bound_agent_id.as_deref(),
            provider,
            self.journal.clone(),
            Default::default(),
        )
    }

    async fn activity(
        &self,
        action: talos_types::SessionActivityAction,
    ) -> talos_types::SessionActivityResponse {
        self.harness
            .session_activity(self.session.clone(), action)
            .await
            .unwrap()
    }
}

fn prompt_blocks(calls: &[serde_json::Value]) -> Vec<&[serde_json::Value]> {
    calls
        .iter()
        .filter(|c| c["method"] == "session/prompt")
        .map(|c| c["params"]["prompt"].as_array().unwrap().as_slice())
        .collect()
}

async fn shutdown_harness(harness: &dyn AgentHarness) {
    harness.shutdown(Duration::from_secs(5)).await.unwrap();
}

async fn wait_block_started(events: &mut AgentProgressEventReceiver, label: &str) {
    tokio::time::timeout(Duration::from_secs(20), async {
        loop {
            let event = events.recv().await.unwrap();
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
    })
    .await
    .expect(label);
}

fn user_action_reply(
    mut params: AgentRunParams,
    message_id: &str,
    action_id: String,
    response: UserActionResponse,
) -> AgentRunParams {
    params.intent = agent_protocol::AgentRunIntent::RespondUserAction;
    params.input.message_id = message_id.into();
    params.input.blocks = vec![block(AgentUserContent::UserActionResponse {
        action_id,
        response,
    })];
    params
}

fn fork_params(
    source: &AgentSessionContext,
    target: &AgentSessionContext,
    at_turn_id: &str,
) -> agent_protocol::AgentSessionForkParams {
    agent_protocol::AgentSessionForkParams {
        source: source.clone(),
        target: target.clone(),
        at_turn_id: at_turn_id.into(),
    }
}

fn make_provider(home: &Path, log: &Path, journal: Store, script: &str) -> AcpProvider {
    make_provider_with(home, log, journal, script, &[], false)
}

fn make_provider_with(
    home: &Path,
    log: &Path,
    journal: Store,
    script: &str,
    extra_args: &[&str],
    strict_files: bool,
) -> AcpProvider {
    let create = if script == "agy.py" {
        AcpProvider::with_compatibility_negotiation
    } else {
        AcpProvider::new
    };
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agent/provider-acp/tests/fixtures")
        .join(script);
    let mut args = vec![
        script.to_string_lossy().into_owned(),
        log.to_string_lossy().into_owned(),
    ];
    args.extend(extra_args.iter().map(|s| (*s).to_owned()));
    let params = AcpProviderParams {
        provider_id: "fixture".into(),
        command: "python3".into(),
        args,
        env: BTreeMap::new(),
        state_root: home.join("native-bindings"),
        binding_store: Arc::new(SqliteAcpBindingStore(journal)),
        file_limits: Default::default(),
        save_file: if strict_files {
            Arc::new(|_, _, _| panic!("unexpected file save"))
        } else {
            Arc::new({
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
            })
        },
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
    invoke_execution(client.start(params).await.unwrap()).await
}

async fn invoke_execution(
    mut execution: agent_protocol::AgentRunExecution,
) -> (Vec<AgentEvent>, AgentRunSettlement) {
    tokio::time::timeout(Duration::from_secs(20), async {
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
    .expect("SDK-backed Turn must terminate")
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
async fn acp_snapshot_is_canonical_through_execution_replay_and_history() {
    let fixture = Fixture::new().await;
    let home = tempfile::tempdir().unwrap();
    let config = Arc::new(RwLock::new(
        Config::default()
            .with_runtime_paths(TalosPaths::from_home(home.path().to_owned()))
            .with_workspace_definition(WorkspaceDefinition::new(
                "workspace-1",
                &fixture.workspace_base,
            )),
    ));
    let execution = ExecutionEngine::new(
        "node-1".into(),
        config,
        vec![(
            talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            fixture.harness.clone(),
        )],
    );
    let peer = uuid::Uuid::new_v4().to_string();
    let bind: super::LocalResourceBinder =
        Arc::new(|_| Box::pin(async { Ok(Box::new(()) as Box<dyn Send>) }));
    let params = fixture.params("session-1", "snapshot-turn", "snapshot");
    let identity = params.context.identity();
    let run = execution
        .start_turn(params.clone(), &peer, &bind)
        .await
        .unwrap();
    let (events, settlement) = invoke_execution(run).await;
    finished(settlement);
    let mut request = agent_protocol::AgentSessionTitleParams {
        session: params.context.session.clone(),
        identity: identity.clone(),
        mode: agent_protocol::AgentSessionTitleMode::Generate,
    };
    let title = execution
        .generate_session_title_typed(request.clone())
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
    let run = execution.start_turn(params, &peer, &bind).await.unwrap();
    let (replayed, settlement) = invoke_execution(run).await;
    finished(settlement);
    assert_eq!(replayed, stored);
    assert_eq!(prompt_blocks(&fixture.requests()), prompts);
    let page = execution
        .read_session_events_typed(agent_protocol::AgentSessionEventsParams {
            session: fixture.session.clone(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    assert_eq!(page.events.len(), stored.len());
    request.mode = agent_protocol::AgentSessionTitleMode::ReadRetained;
    assert_eq!(
        execution
            .generate_session_title_typed(request)
            .await
            .unwrap(),
        title
    );
    execution
        .shutdown_target(
            &talos_agent::ProviderInstanceKey::Agent(TEST_AGENT_ID.into()),
            Duration::from_secs(5),
        )
        .await
        .unwrap();
}

async fn check_rejected_before_prompt(
    script: &str,
    turn: &str,
    mode: UserPermissionMode,
    expect_set_option: bool,
) {
    let fixture = Fixture::with_fixture(script).await;
    let mut params = fixture.params("session-1", turn, "must not run");
    params.context.permission_mode = Some(mode);
    let (_, settlement) = invoke(fixture.harness.as_ref(), params).await;
    assert!(
        matches!(settlement, AgentRunSettlement::Finished { result: Err(error), .. }
        if error.is_code(ErrorCode::InvalidRequest))
    );
    let methods = fixture.methods();
    if expect_set_option {
        assert!(methods.iter().any(|m| m == "session/set_config_option"));
    }
    assert!(!methods.iter().any(|m| m == "session/prompt"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn acp_mode_fallback_fails_before_sending_the_prompt() {
    check_rejected_before_prompt(
        "agent.py",
        "mode-fallback",
        UserPermissionMode::ApproveForMe,
        true,
    )
    .await;
}

#[tokio::test]
async fn acp_permission_waits_and_resumes_with_the_exact_native_option() {
    check_permission(Fixture::new().await, true).await;
}

#[tokio::test]
async fn agy_v1_does_not_substitute_accept_edits_for_full_access() {
    check_rejected_before_prompt("agy.py", "full", UserPermissionMode::FullAccess, false).await;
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
            UserActionResponse::Form(talos_types::UserFormResponse::Submitted {
                values: BTreeMap::from([(
                    "color".into(),
                    talos_types::UserFormValue::Single("r".into()),
                )]),
            }),
            "color:r",
        ),
    ] {
        if prompt == "form" && !v2 {
            continue;
        }
        let params = fixture.params("session-1", prompt, prompt);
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
        let params = user_action_reply(
            params,
            &format!("{prompt}-reply"),
            action.action_id.clone(),
            response,
        );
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
            .interrupt(interrupt_params(identity.clone()))
            .await
            .unwrap(),
        AgentInterruptOutcome::Cancelled
    );
    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    assert!(
        matches!(&stored.last().unwrap().payload, AgentEventPayload::TurnFailed(failure) if failure.error.code == ErrorCode::Cancelled)
    );
    fixture
        .run_ok("session-1", "after-approval-cancel", "fast")
        .await;
    fixture.shutdown().await;
}

#[tokio::test]
async fn acp_withdrawn_approval_expires_and_releases_the_session() {
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    let params = fixture.params("session-1", "approval", "permissions");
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
    fixture
        .run_ok("session-2", "barrier", "withdraw-approval")
        .await;

    let params = user_action_reply(
        params,
        "late-reply",
        action.action_id,
        UserActionResponse::ExternalPermission(ExternalPermissionResponse::SelectedOption {
            option_id: "allow-opaque".into(),
        }),
    );
    let identity = params.context.identity();
    assert!(matches!(
        harness.start(params).await,
        Err(error) if error.is_code(ErrorCode::InvalidRequest)
    ));
    harness.interrupt(interrupt_params(identity)).await.unwrap();

    fixture
        .run_ok("session-1", "after-withdrawal", "fast")
        .await;
    fixture.shutdown().await;
}

#[tokio::test]
async fn acp_shared_connection_survives_session_close_and_native_restart_resume() {
    let fixture = Fixture::new().await;
    for (session, turn, input) in [
        ("session-1", "first", "before-echo"),
        ("session-2", "second", "fast"),
    ] {
        fixture.run_ok(session, turn, input).await;
    }
    let cursor = fixture.cursor(&fixture.session).await;
    fixture
        .harness
        .close_session(fixture.session.clone(), cursor.clone())
        .await
        .unwrap();
    fixture.run_ok("session-2", "third", "still running").await;
    assert_eq!(fixture.method_count("initialize"), 1);
    fixture.shutdown().await;
    let reopened = fixture.reopen();
    // Cold close preserves a binding. Retirement clears the other one locally.
    let before = fixture.methods();
    reopened
        .close_session(fixture.session.clone(), cursor)
        .await
        .unwrap();
    let other = AgentSessionContext {
        session_id: "session-2".into(),
        ..fixture.session.clone()
    };
    let other_cursor = fixture.cursor(&other).await;
    reopened.retire_session(other, other_cursor).await.unwrap();
    assert_eq!(fixture.methods(), before);
    finished(
        invoke(
            reopened.as_ref(),
            fixture.params("session-1", "resumed", "after restart"),
        )
        .await
        .1,
    );
    assert!(fixture
        .methods()
        .iter()
        .any(|method| method == "session/resume"));

    // Another process can clear the same home while this handle is idle.
    let peer = fixture.reopen();
    let cursor = peer
        .read_session_execution_state(fixture.session.clone())
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    peer.clear_session(fixture.session.clone(), cursor)
        .await
        .unwrap();
    shutdown_harness(peer.as_ref()).await;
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
    shutdown_harness(reopened.as_ref()).await;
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
    wait_block_started(
        &mut execution.events,
        "native prompt must start before cancellation",
    )
    .await;
    let before = fixture.methods();
    fixture.run_ok("session-2", "parallel", "fast").await;
    let outcome = fixture
        .harness
        .interrupt(interrupt_params(identity))
        .await
        .unwrap();
    assert_eq!(outcome, AgentInterruptOutcome::Cancelled);
    let err = drain_finished(execution.events, execution.settlement)
        .await
        .unwrap_err();
    assert!(err.is_code(ErrorCode::Cancelled));
    fixture.run_ok("session-1", "after-cancel", "fast").await;
    assert!(!fixture.methods()[before.len()..]
        .iter()
        .any(|m| m == "initialize"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn native_replay_and_exact_fork_preserve_the_canonical_journal() {
    use talos_types::{SessionActivityAction, SessionActivityResponse};
    let fixture = Fixture::ordinary("agent.py").await;
    let harness = fixture.harness.as_ref();
    let params = fixture.params("session-1", "source-turn", "snapshot");
    let identity = params.context.identity();
    let (events, settlement) = invoke(harness, params).await;
    finished(settlement);
    let SessionActivityResponse::NativeHistory { messages } =
        fixture.activity(SessionActivityAction::NativeHistory).await
    else {
        panic!("expected native history")
    };
    assert_eq!(messages.len(), 301);
    assert_eq!(messages[0].text, "authoritative answer");
    assert!(matches!(
        fixture.activity(SessionActivityAction::BackgroundWork).await,
        SessionActivityResponse::BackgroundWork {items} if items.is_empty()
    ));
    assert_eq!(
        fixture.journal.turn_events(&identity).await.unwrap(),
        events
    );
    let target = fixture.params("forked", "next-turn", "fast");
    harness
        .fork_session_history(fork_params(
            &fixture.session,
            &target.context.session,
            "source-turn",
        ))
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
    fixture.shutdown().await;
}

#[tokio::test]
async fn worktree_binding_blocks_new_native_forks_but_preserves_retries() {
    let fixture = Fixture::ordinary("agent.py").await;
    let harness = fixture.harness.as_ref();
    let mut params = fixture.params("session-1", "source", "snapshot");
    let checkout = fixture._home.path().join("checkout");
    std::fs::create_dir(&checkout).unwrap();
    params.context.working_directory = Some(checkout.clone());
    finished(invoke(harness, params).await.1);
    let mut fork = fork_params(
        &fixture.session,
        &fixture.params("first", "next", "fast").context.session,
        "source",
    );
    let cutoff = harness.fork_session_history(fork.clone()).await.unwrap();
    let before = fixture.methods();

    // The source acquired an execution-owned checkout after the first Fork committed.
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
    fixture.shutdown().await;
}

#[tokio::test]
async fn oversized_native_preview_closes_replay_but_preserves_exact_fork() {
    let fixture = Fixture::ordinary("agent.py").await;
    let harness = fixture.harness.as_ref();
    fixture.run_ok("session-1", "source", "large-history").await;
    let preview = harness
        .session_activity(
            fixture.session.clone(),
            talos_types::SessionActivityAction::NativeHistory,
        )
        .await;
    assert!(preview.is_err_and(|error| error.is_code(ErrorCode::InvalidRequest)));
    assert_eq!(fixture.methods().last().unwrap(), "session/close");
    harness
        .fork_session_history(fork_params(
            &fixture.session,
            &fixture.params("forked", "next", "fast").context.session,
            "source",
        ))
        .await
        .unwrap();
    fixture.shutdown().await;
}

#[tokio::test]
async fn background_read_resumes_the_bound_session_without_repeating_the_prompt() {
    use talos_types::{
        AgentWorkKind, SessionActivityAction as Action, SessionActivityResponse as Response,
    };
    let fixture = Fixture::new().await;
    fixture.run_ok("session-1", "start", "watch").await;
    let cursor = fixture.cursor(&fixture.session).await;
    fixture
        .harness
        .close_session(fixture.session.clone(), cursor)
        .await
        .unwrap();
    let Response::BackgroundWork { items } = fixture.activity(Action::BackgroundWork).await else {
        panic!()
    };
    assert!(matches!(items.as_slice(), [job] if job.id == "job-1" && job.cancellable));
    fixture
        .activity(Action::CancelWork {
            kind: AgentWorkKind::Tool,
            id: "job-1".into(),
        })
        .await;
    assert_eq!(prompt_blocks(&fixture.requests()).len(), 1);
    fixture.shutdown().await;
}

#[tokio::test]
async fn lost_terminal_is_unknown_after_resume_and_cannot_be_stopped() {
    use talos_types::{
        AgentWorkKind, SessionActivityAction as Action, SessionActivityResponse as Response,
    };
    let fixture = Fixture::new().await;
    let harness = fixture.harness.as_ref();
    fixture.run_ok("session-1", "start", "background").await;
    let _ = invoke(
        harness,
        fixture.params("session-2", "disconnect", "disconnect"),
    )
    .await;
    let Response::BackgroundWork { items } = fixture.activity(Action::BackgroundWork).await else {
        panic!()
    };
    let terminal = items.iter().find(|item| item.id == "term-1").unwrap();
    assert!(terminal.status.is_none() && !terminal.cancellable);
    assert!(harness
        .session_activity(
            fixture.session.clone(),
            Action::CancelWork {
                kind: AgentWorkKind::Terminal,
                id: "term-1".into(),
            },
        )
        .await
        .is_err());
    assert!(!fixture.methods().iter().any(|m| m == "terminal/cancel"));
    fixture.run_ok("session-1", "again", "background").await;
    fixture.shutdown().await;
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
    let events = fixture.run_ok("session-1", "start", "background").await;
    let metrics = fixture
        .journal
        .history_metrics(&events[0].identity)
        .await
        .unwrap();
    assert_eq!(metrics.usage.total_tokens, 10);
    let Response::AccountStatus { status } = fixture.activity(Action::AccountStatus).await else {
        panic!()
    };
    assert_eq!(
        status.authentication,
        Some(talos_types::AgentAuthenticationState::Authenticated)
    );
    assert_eq!(status.quota.unwrap()[0].meters[0].used_percent, Some(36.5));
    let Response::BackgroundWork { items } = fixture.activity(Action::BackgroundWork).await else {
        panic!()
    };
    assert_eq!(items.len(), 2);
    assert!(items.iter().all(|item| item.cancellable), "{items:?}");
    let Response::CancelWork { item } = fixture
        .activity(Action::CancelWork {
            kind: AgentWorkKind::Terminal,
            id: "term-1".into(),
        })
        .await
    else {
        panic!()
    };
    assert!(
        matches!(item.output.first(), Some(TalosContentItem::BashOutput {stdout, ..}) if stdout=="ab"),
        "{item:?}"
    );
    let Response::BackgroundWork { items } = fixture.activity(Action::BackgroundWork).await else {
        panic!()
    };
    assert!(items
        .iter()
        .any(|item| item.id == "job-1" && item.cancellable));
    fixture
        .activity(Action::CancelWork {
            kind: AgentWorkKind::Tool,
            id: "job-1".into(),
        })
        .await;
    assert!(!fixture.methods().iter().any(|m| m == "session/cancel"));
    fixture.run_ok("session-1", "continue", "fast").await;
    fixture.shutdown().await;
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
    fixture.shutdown().await;

    let reopened = fixture.reopen();
    reopened
        .session_activity(
            fixture.session.clone(),
            talos_types::SessionActivityAction::AccountStatus,
        )
        .await
        .unwrap();
    assert_eq!(
        reopened
            .interrupt(interrupt_params(identity))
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
    shutdown_harness(reopened.as_ref()).await;
}

#[tokio::test]
async fn agy_v1_rejects_dynamic_input_without_recording_or_stopping_the_prompt() {
    let fixture = Fixture::with_fixture("agy.py").await;
    let params = fixture.params("session-1", "running", "hold-input");
    let identity = params.context.identity();
    let mut execution = fixture.harness.start(params).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    wait_block_started(&mut execution.events, "V1 prompt started").await;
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
    fixture.run_ok("session-2", "release", "finish-input").await;
    drain_finished(execution.events, execution.settlement)
        .await
        .unwrap();
    let stored = fixture.journal.turn_events(&identity).await.unwrap();
    assert!(!stored.iter().any(|event| matches!(&event.payload,
        AgentEventPayload::MessageCompleted(message) if message.message_id == "rejected")));
    assert!(!fixture
        .methods()
        .iter()
        .any(|method| method == "session/cancel"));
    fixture.shutdown().await;
}

#[tokio::test]
async fn agy_v1_streams_before_prompt_completion_and_loads_without_echoing_history() {
    use talos_types::{SessionActivityAction, SessionActivityResponse};
    let fixture = Fixture::with_fixture("agy.py").await;
    let catalog = fixture
        .harness
        .model_catalog(fixture.session.workspace.clone(), false)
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
            let SessionActivityResponse::AccountStatus { status } =
                fixture.activity(SessionActivityAction::AccountStatus).await
            else {
                panic!("expected account status")
            };
            assert_eq!(
                status.authentication,
                Some(talos_types::AgentAuthenticationState::Authenticated)
            );
            let SessionActivityResponse::NativeHistory { messages } =
                fixture.activity(SessionActivityAction::NativeHistory).await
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
    assert_eq!(fixture.method_count("session/new"), 1);
    let prompts = prompt_blocks(&calls);
    let first = prompts[0];
    assert_eq!(first[0]["text"], "first");
    assert!(first[1]["resource"]["text"]
        .as_str()
        .unwrap()
        .contains("Act as the isolated fixture identity."));
    assert_eq!(prompts[1].len(), 1);
    fixture.shutdown().await;
}

#[tokio::test]
async fn v1_fork_requires_an_exact_still_authorized_turn_boundary() {
    let fixture = Fixture::ordinary("agy.py").await;
    let harness = fixture.harness.as_ref();
    for turn in ["anonymous", "exact", "revoked", "latest"] {
        fixture.run_ok("session-1", turn, turn).await;
    }
    let target = fixture.params("forked", "next-turn", "next");
    let fork = |turn: &str| {
        harness.fork_session_history(fork_params(&fixture.session, &target.context.session, turn))
    };
    for turn in ["anonymous", "revoked"] {
        assert!(fork(turn)
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
    fork("exact").await.unwrap();
    finished(invoke(harness, target).await.1);
    let calls = fixture.requests();
    assert_eq!(calls.last().unwrap()["params"]["sessionId"], "child");
    fixture.shutdown().await;
}
