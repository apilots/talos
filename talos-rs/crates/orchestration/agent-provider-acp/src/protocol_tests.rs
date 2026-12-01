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
        if VERSION == 1 { "1" } else { "2" },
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
