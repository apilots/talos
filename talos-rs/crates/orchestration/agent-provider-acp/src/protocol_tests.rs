use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use agent_protocol::{
    AgentCommandIdentity, AgentInterruptParams, AgentRunIntent, AgentSessionEventsParams,
};
use talos_agent::{
    create_agent_harness, AgentContext, AgentHarness, AgentRunParams, AgentRunSettlement,
    AgentSessionContext, LocalExecutionHarness,
};
use talos_agent_api::{
    AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
};
use talos_store::execution::WorkerExecutionStore;
use talos_types::{
    AgentUserContent, IdempotentCommand, ModelInfo, ModelRef, ModelSelection, ProviderModelConfig,
    SessionTreeIdentity, UserPermissionMode,
};

use super::{AcpLaunch, AcpProvider};

#[derive(Clone)]
struct Mock<const VERSION: u8>;

impl<const VERSION: u8> AcpLaunch for Mock<VERSION> {
    const EXECUTABLE: &'static str = "python3";
    const ARGUMENTS: &'static [&'static str] = &[
        "-u",
        "-c",
        include_str!("../tests/peer.py"),
        if VERSION == 1 || VERSION == 9 {
            "1"
        } else {
            "2"
        },
        if VERSION == 3 {
            "rich"
        } else if VERSION == 4 {
            "startup"
        } else if VERSION == 5 {
            "mcp"
        } else if VERSION == 6 || VERSION == 9 {
            "trusted"
        } else if VERSION == 7 {
            "trusted-unadvertised"
        } else if VERSION == 8 {
            "trusted-dirs-unadvertised"
        } else {
            "text"
        },
    ];
}

fn harness<const VERSION: u8>(
    dir: &Path,
    store: Arc<WorkerExecutionStore>,
) -> LocalExecutionHarness {
    LocalExecutionHarness::new(
        create_agent_harness(
            "mock".into(),
            AcpProvider::<Mock<VERSION>>::new(dir.join("acp")),
            store.clone(),
        ),
        store,
    )
}

fn params(dir: &Path, text: &str) -> AgentRunParams {
    let turn_id = format!("turn-{text}");
    let model = ModelRef {
        provider: "test".into(),
        id: "model".into(),
    };
    AgentRunParams {
        subagent_limit: None,
        command: Some(AgentCommandIdentity {
            command: IdempotentCommand::TurnSubmission,
            idempotency_key: text.into(),
            request_id: text.into(),
        }),
        automation_origin: None,
        context: AgentContext {
            tree_identity: SessionTreeIdentity::Primary,
            history_cursor: None,
            session: AgentSessionContext {
                agent_id: "mock".into(),
                session_id: "talos-session".into(),
                workspace: talos_config::EffectiveWorkspace {
                    workspace_id: "workspace".into(),
                    user_id: "user".into(),
                    root: dir.join("workspace"),
                },
            },
            turn_id: turn_id.clone(),
            project_id: None,
            working_directory: None,
            environment: None,
            model: ModelInfo::from_provider_model(
                model.provider.clone(),
                ProviderModelConfig {
                    id: model.id.clone(),
                    name: "Model".into(),
                    context_window: 32_768,
                    reasoning: false,
                    reasoning_effort: Default::default(),
                    reasoning_efforts: None,
                    reasoning_replay: Default::default(),
                    request_parameters: Default::default(),
                    speed: Default::default(),
                    input: Vec::new(),
                    cost: Default::default(),
                },
            ),
            model_selection: ModelSelection::without_reasoning(model),
            permission_mode: UserPermissionMode::FullAccess,
        },
        input: AgentMessage {
            message_id: format!("message-{text}"),
            turn_id,
            role: AgentMessageRole::User,
            status: AgentMessageStatus::Completed,
            blocks: vec![AgentMessageBlock {
                block_id: format!("block-{text}"),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::UserContent(AgentUserContent::Text {
                    text: text.into(),
                }),
                started_at: 1,
                completed_at: Some(1),
            }],
            created_at: 1,
            completed_at: Some(1),
        },
        intent: AgentRunIntent::Start,
    }
}

async fn run(harness: &LocalExecutionHarness, params: AgentRunParams) {
    let mut run = harness.start(params).await.unwrap();
    run.admission.permit.consume().await.unwrap();
    while run.events.recv().await.is_some() {}
    let settlement = run.settlement.recv().await.unwrap();
    assert!(
        matches!(
            settlement,
            AgentRunSettlement::Finished { result: Ok(()), .. }
        ),
        "{settlement:?}"
    );
}

async fn persisted_texts(
    harness: &LocalExecutionHarness,
    session: AgentSessionContext,
) -> Vec<String> {
    let page = harness
        .read_session_events(AgentSessionEventsParams {
            session,
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    page.events
        .into_iter()
        .filter_map(|event| match event.event.payload {
            AgentEventPayload::MessageBlockCompleted(event) => match event.block.content {
                AgentMessageBlockContent::AssistantText(text) => Some(text.text),
                _ => None,
            },
            _ => None,
        })
        .collect()
}

async fn assert_resume<const VERSION: u8>() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let first = params(dir.path(), "first");
    let session = first.context.session.clone();
    let worker = harness::<VERSION>(dir.path(), store.clone());
    run(&worker, first.clone()).await;
    assert_eq!(
        persisted_texts(&worker, session.clone()).await,
        ["hello world"]
    );

    let history = worker
        .read_session_events(AgentSessionEventsParams {
            session: session.clone(),
            after_cursor: None,
            limit: 256,
        })
        .await
        .unwrap();
    assert!(history.events.iter().any(|event| {
        let AgentEventPayload::MessageBlockCompleted(event) = &event.event.payload else { return false };
        let AgentMessageBlockContent::ToolResult(result) = &event.block.content else { return false };
        matches!(result.content.as_slice(), [talos_types::talos::TalosContentItem::Diff { files }] if files[0].path == "/tmp/example")
    }));

    let cursor = worker
        .read_session_execution_state(session.clone())
        .await
        .unwrap()
        .unwrap()
        .history_cursor;
    worker.close_session(session.clone(), cursor).await.unwrap();
    worker.shutdown(Duration::from_secs(5)).await.unwrap();

    let worker = harness::<VERSION>(dir.path(), store);
    run(&worker, first).await;
    run(&worker, params(dir.path(), "second")).await;
    assert_eq!(
        persisted_texts(&worker, session).await,
        ["hello world", "hello again"]
    );
    worker.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn v1_fallback_loads_without_replaying_the_prompt() {
    tokio::time::timeout(Duration::from_secs(12), assert_resume::<1>())
        .await
        .unwrap();
}

#[tokio::test]
async fn v2_waits_for_idle_and_resumes_without_replaying_the_prompt() {
    tokio::time::timeout(Duration::from_secs(12), assert_resume::<2>())
        .await
        .unwrap();
}

#[tokio::test]
async fn v2_interrupt_cancels_foreground_and_preserves_the_live_session() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(WorkerExecutionStore::open(&dir.path().join("worker.sqlite")).await.unwrap());
        let worker = harness::<2>(dir.path(), store);
        let params_to_cancel = params(dir.path(), "cancel");
        let mut run_to_cancel = worker.start(params_to_cancel.clone()).await.unwrap();
        run_to_cancel.admission.permit.consume().await.unwrap();
        while let Some(event) = run_to_cancel.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
        worker.interrupt(AgentInterruptParams {
            agent_id: "mock".into(),
            identity: params_to_cancel.context.identity(),
        }).await.unwrap();
        let settlement = run_to_cancel.settlement.recv().await.unwrap();
        assert!(matches!(settlement, AgentRunSettlement::Finished { result: Err(ref error), .. } if error.is_code(talos_error::ErrorCode::Cancelled)), "{settlement:?}");
        run(&worker, params(dir.path(), "next")).await;
        assert_eq!(persisted_texts(&worker, params_to_cancel.context.session).await, ["hello ", "hello world"]);
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    }).await.unwrap();
}

async fn assert_permission<const VERSION: u8>() {
    let dir = tempfile::tempdir().unwrap();
    let store = Arc::new(
        WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
            .await
            .unwrap(),
    );
    let worker = harness::<VERSION>(dir.path(), store);
    let mut request = params(dir.path(), "permission");
    request.context.permission_mode = UserPermissionMode::AskForApproval;
    let mut execution = worker.start(request.clone()).await.unwrap();
    execution.admission.permit.consume().await.unwrap();
    let activity = loop {
        if let Some(activity) = worker
            .read_session_activity(request.context.session.clone())
            .await
            .unwrap()
        {
            if !activity.activity.pending_actions.is_empty()
                && (VERSION == 1
                    || activity
                        .activity
                        .terminals
                        .first()
                        .is_some_and(|terminal| terminal.output.len() == 300))
            {
                break activity;
            }
        }
        tokio::task::yield_now().await;
    };
    let reviewed_tool = activity
        .activity
        .tools
        .iter()
        .find(|tool| tool.tool_call_id == "edit")
        .unwrap();
    assert_eq!(
        serde_json::to_value(reviewed_tool.arguments.as_ref().unwrap()).unwrap(),
        serde_json::json!({"path":"/tmp/example","mode":"replace"})
    );
    assert_eq!(reviewed_tool.locations[0].line, Some(3));
    assert!(reviewed_tool
        .result
        .as_ref()
        .unwrap()
        .content
        .iter()
        .any(|item| matches!(item, talos_types::TalosContentItem::Diff { .. })));
    let action = &activity.activity.pending_actions[0];
    let talos_types::UserActionParams::ExternalPermission(permission) = &action.params else {
        panic!("Expected external permission");
    };
    assert_eq!(
        permission
            .options
            .iter()
            .map(|option| option.id.as_str())
            .collect::<Vec<_>>(),
        ["allow", "deny"]
    );
    worker
        .respond_session_activity(
            request.context.session.clone(),
            activity.cursor.generation,
            action.action_id.clone(),
            talos_types::UserActionResponse::ExternalPermission(
                talos_types::ExternalPermissionResponse::SelectedOption {
                    option_id: "allow".into(),
                },
            ),
        )
        .await
        .unwrap();
    while execution.events.recv().await.is_some() {}
    assert!(matches!(
        execution.settlement.recv().await.unwrap(),
        AgentRunSettlement::Finished { result: Ok(()), .. }
    ));
    assert_eq!(
        persisted_texts(&worker, request.context.session).await,
        ["hello approved"]
    );
    worker.shutdown(Duration::from_secs(5)).await.unwrap();
}

#[tokio::test]
async fn v2_permission_responds_while_original_prompt_keeps_receiving_updates() {
    tokio::time::timeout(Duration::from_secs(12), assert_permission::<2>())
        .await
        .unwrap();
}

#[tokio::test]
async fn v1_permission_responds_without_restarting_the_original_prompt() {
    tokio::time::timeout(Duration::from_secs(12), assert_permission::<1>())
        .await
        .unwrap();
}

#[tokio::test]
async fn background_activity_survives_foreground_settlement_and_cancels_independently() {
    tokio::time::timeout(Duration::from_secs(12), async {
        use talos_agent_api::{AgentActivityTarget, AgentSessionToolStatus};
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = harness::<2>(dir.path(), store.clone());
        let request = params(dir.path(), "background");
        let scope = request.context.session.clone();
        run(&worker, request).await;
        let activity = loop {
            let activity = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if activity
                .activity
                .terminals
                .first()
                .is_some_and(|terminal| terminal.output == [228, 189, 160, 229, 165, 189])
            {
                break activity;
            }
            tokio::task::yield_now().await;
        };
        assert_eq!(activity.activity.background.as_ref().unwrap().len(), 3);
        assert_eq!(
            activity.activity.tools[0].status,
            AgentSessionToolStatus::Paused
        );
        let generation = activity.cursor.generation;
        worker
            .cancel_session_activity(
                scope.clone(),
                generation,
                AgentActivityTarget::ToolCall {
                    scope: talos_agent_api::AgentActivityScope::Root,
                    tool_call_id: "watcher".into(),
                },
            )
            .await
            .unwrap();
        loop {
            let snapshot = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if snapshot.activity.tools[0].status == AgentSessionToolStatus::Cancelled {
                assert!(snapshot.activity.terminals[0].exit_status.is_none());
                break;
            }
            tokio::task::yield_now().await;
        }
        worker
            .cancel_session_activity(
                scope.clone(),
                generation,
                AgentActivityTarget::Terminal {
                    scope: talos_agent_api::AgentActivityScope::Root,
                    terminal_id: "terminal-1".into(),
                },
            )
            .await
            .unwrap();
        worker
            .cancel_session_activity(
                scope.clone(),
                generation,
                AgentActivityTarget::Child {
                    session_id: "child-1".into(),
                },
            )
            .await
            .unwrap();
        loop {
            let snapshot = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if snapshot.activity.background == Some(Vec::new()) {
                assert_eq!(
                    snapshot.activity.terminals[0]
                        .exit_status
                        .as_ref()
                        .unwrap()
                        .signal
                        .as_deref(),
                    Some("SIGTERM")
                );
                break;
            }
            tokio::task::yield_now().await;
        }
        assert!(store
            .execution_state(&scope)
            .await
            .unwrap()
            .unwrap()
            .active_turn
            .is_none());
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn v2_live_input_is_acknowledged_after_insertion_without_restarting_the_prompt() {
    tokio::time::timeout(Duration::from_secs(12), async {
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = harness::<2>(dir.path(), store);
        let request = params(dir.path(), "steer");
        let mut execution = worker.start(request.clone()).await.unwrap();
        execution.admission.permit.consume().await.unwrap();
        while let Some(event) = execution.events.recv().await {
            if matches!(event.payload, AgentEventPayload::MessageBlockStarted(_)) {
                break;
            }
        }
        let mut input = params(dir.path(), "live").input;
        input.turn_id = request.context.turn_id.clone();
        let admitted = worker
            .submit_input(agent_protocol::AgentInputParams {
                command: None,
                agent_id: "mock".into(),
                identity: request.context.identity(),
                input,
            })
            .await
            .unwrap();
        admitted.permit.consume().await.unwrap();
        while execution.events.recv().await.is_some() {}
        let settlement = execution.settlement.recv().await.unwrap();
        assert!(matches!(
            settlement,
            AgentRunSettlement::Finished { result: Ok(()), .. }
        ));
        assert_eq!(
            persisted_texts(&worker, request.context.session).await,
            ["hello steered"]
        );
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn concurrent_background_and_child_permissions_respond_without_creating_a_turn() {
    tokio::time::timeout(Duration::from_secs(12), async {
        use talos_types::{ExternalPermissionResponse, UserActionResponse, UserActionState};
        let dir = tempfile::tempdir().unwrap();
        let store = Arc::new(
            WorkerExecutionStore::open(&dir.path().join("worker.sqlite"))
                .await
                .unwrap(),
        );
        let worker = harness::<2>(dir.path(), store.clone());
        let request = params(dir.path(), "background-permission");
        let scope = request.context.session.clone();
        run(&worker, request).await;
        let activity = loop {
            let event = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if event.activity.pending_actions.len() == 2 {
                break event;
            }
            tokio::task::yield_now().await;
        };
        let first = activity.activity.pending_actions[0].action_id.clone();
        let second = activity.activity.pending_actions[1].action_id.clone();
        worker
            .respond_session_activity(
                scope.clone(),
                activity.cursor.generation,
                first,
                UserActionResponse::ExternalPermission(
                    ExternalPermissionResponse::SelectedOption {
                        option_id: "allow".into(),
                    },
                ),
            )
            .await
            .unwrap();
        let event = worker
            .read_session_activity(scope.clone())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            event
                .activity
                .pending_actions
                .iter()
                .map(|action| action.state)
                .collect::<Vec<_>>(),
            [UserActionState::Resolved, UserActionState::Pending]
        );
        worker
            .respond_session_activity(
                scope.clone(),
                activity.cursor.generation,
                second,
                UserActionResponse::ExternalPermission(ExternalPermissionResponse::Cancelled),
            )
            .await
            .unwrap();
        loop {
            let event = worker
                .read_session_activity(scope.clone())
                .await
                .unwrap()
                .unwrap();
            if event.activity.terminals[0].output.ends_with(b"!!") {
                break;
            }
            tokio::task::yield_now().await;
        }
        assert_eq!(
            store
                .terminal_events(&scope.session_id, None, 256)
                .await
                .unwrap()
                .len(),
            1
        );
        assert!(store
            .execution_state(&scope)
            .await
            .unwrap()
            .unwrap()
            .active_turn
            .is_none());
        worker.shutdown(Duration::from_secs(5)).await.unwrap();
    })
    .await
    .unwrap();
}

#[path = "scenario_tests.rs"]
mod scenarios;

#[path = "native_management_tests.rs"]
mod native_management;
