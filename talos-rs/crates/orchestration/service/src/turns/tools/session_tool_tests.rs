use super::*;
use crate::computer::host::tests::UnusedFiles;
use crate::computer::{ExecutionRuntime, SessionResources};
use agent_protocol::{
    AgentExecutionCommand, AgentExecutionSettlement, AgentRunCheckpoint, AgentSessionContext,
};
use serde_json::json;
use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageRole, AgentMessageStatus,
    AgentRunMetrics, AgentStopReason, AgentTurnCompleted, AgentTurnRef, AgentTurnStarted,
};
use talos_config::{Config, EffectiveWorkspace, TalosPaths};
use talos_tools::tools::session::session_model_envelope_bytes;
use talos_tools::{ToolContext, ToolDispatchOutcome, ToolRegistry};
use talos_types::{AgentPath, SessionToolListResult, SessionTreeIdentity};

fn session_ctx(session_id: &str, user_id: &str, workspace_id: &str) -> AgentSessionContext {
    AgentSessionContext {
        definition: None,
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some("agent-1".into()),
        session_id: session_id.into(),
        workspace: EffectiveWorkspace {
            workspace_id: workspace_id.into(),
            user_id: user_id.into(),
            root: "/tmp/execution".into(),
        },
    }
}

async fn seed_run(
    store: &SqliteExecutionStore,
    session: &AgentSessionContext,
    turn_id: &str,
    project_id: Option<&str>,
    tree_identity: SessionTreeIdentity,
    occurred_at: i64,
) {
    let mut config = Config::default();
    crate::test_support::config::configure_model(&mut config);
    let mut params = crate::test_support::config::run_params(
        &config,
        session.clone(),
        &format!("msg-{turn_id}"),
    );
    params.context.tree_identity = tree_identity;
    params.context.turn_id = turn_id.into();
    params.context.project_id = project_id.map(str::to_owned);
    params.input.turn_id = turn_id.into();
    let command = AgentExecutionCommand::Run {
        params: Box::new(params),
    };
    let started = AgentEvent {
        identity: AgentTurnRef::new(&session.session_id, turn_id),
        sequence: 1,
        occurred_at,
        payload: AgentEventPayload::TurnStarted(AgentTurnStarted {}),
    };
    let checkpoint = AgentRunCheckpoint {
        last_sequence: 1,
        messages: vec![],
        metrics: AgentRunMetrics::default(),
    };
    store
        .admit(session, &command, vec![started], &checkpoint)
        .await
        .unwrap();
}

async fn setup(path: &std::path::Path) -> (Arc<SqliteExecutionStore>, ToolRegistry) {
    let store = Arc::new(SqliteExecutionStore::open(path).await.unwrap());
    let registry = ToolRegistry::new();
    talos_tools::register_core_local_tools(&registry);
    registry.set_session_control(Arc::new(SessionToolControl::for_test(store.clone())));
    (store, registry)
}

fn caller_context(
    registry: &ToolRegistry,
    session_id: &str,
    user_id: &str,
    turn_id: &str,
) -> ToolContext {
    registry
        .build_context(session_id, user_id, None)
        .with_turn_id(turn_id)
        .with_provider_kind(talos_types::AgentProviderKind::Kernel)
        .with_bound_agent_id("agent-1")
}

#[path = "session_read_tests.rs"]
mod read_tests;

async fn invoke_list(
    registry: &ToolRegistry,
    context: ToolContext,
    args: serde_json::Value,
) -> TalosResult<SessionToolListResult> {
    invoke_session(registry, context, args).await
}

async fn invoke_session<T: serde::de::DeserializeOwned>(
    registry: &ToolRegistry,
    context: ToolContext,
    args: serde_json::Value,
) -> TalosResult<T> {
    let max_bytes = context
        .kernel_config()
        .map_or(MAX_SESSION_SERIALIZED_BYTES, |config| {
            config.tool_result_max_bytes
        });
    let invocation = registry.build_function_invocation("call-session", "session", args)?;
    let outcome = registry
        .execute_invocation_with_context(invocation, context)
        .await
        .map_err(|failure| failure.into_error())?;
    let ToolDispatchOutcome::Executed { payload } = outcome else {
        panic!("session must never suspend for approval UI");
    };
    let payload_bytes = payload.content().len();
    assert!(
        payload_bytes <= MAX_SESSION_RESULT_BYTES,
        "payload exceeded 7500 bytes: {payload_bytes}"
    );
    let serialized_bytes = session_model_envelope_bytes(&payload)?;
    assert!(
        serialized_bytes <= MAX_SESSION_SERIALIZED_BYTES.min(max_bytes),
        "serialized envelope exceeded 10000 bytes: {serialized_bytes}"
    );
    Ok(serde_json::from_value(payload.structured_content().unwrap().clone()).unwrap())
}

#[tokio::test]
async fn list_and_read_enforce_local_primary_scope_and_live_caller() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("execution.sqlite");
    let (store, registry) = setup(&path).await;
    let source = session_ctx("source", "alice", "ws");
    seed_run(
        &store,
        &source,
        "live",
        None,
        SessionTreeIdentity::Primary,
        1,
    )
    .await;
    for (id, owner, workspace, at) in [
        ("bob", "bob", "ws", 6),
        ("retired", "alice", "ws", 5),
        ("remote-workspace", "alice", "other", 4),
        ("local", "alice", "ws", 3),
    ] {
        let session = session_ctx(id, owner, workspace);
        seed_run(
            &store,
            &session,
            "turn",
            Some("project"),
            SessionTreeIdentity::Primary,
            at,
        )
        .await;
        if id == "retired" {
            read_tests::finish_turn(&store, &session, "turn", 0).await;
            store.retire(&session).await.unwrap();
        }
    }
    seed_run(
        &store,
        &session_ctx("child", "alice", "ws"),
        "turn",
        Some("project"),
        SessionTreeIdentity::Subagent {
            parent: AgentTurnRef::new("source", "live"),
            tree_root_session_id: "source".into(),
            path: AgentPath::root().join("worker").unwrap(),
        },
        7,
    )
    .await;

    let ctx = caller_context(&registry, "source", "alice", "live");
    let page = invoke_list(&registry, ctx.clone(), json!({"action":"list"}))
        .await
        .unwrap();
    assert_eq!(
        page.data
            .iter()
            .map(|item| item.session_id.as_str())
            .collect::<Vec<_>>(),
        ["remote-workspace", "local", "source"]
    );
    let filtered = invoke_list(
        &registry,
        ctx.clone(),
        json!({"action":"list","sessionId":"local","projectId":"project","limit":1}),
    )
    .await
    .unwrap();
    assert_eq!(filtered.data, [page.data[1].clone()]);
    assert!(filtered.next_cursor.is_none());
    assert!(invoke_list(
        &registry,
        ctx.clone(),
        json!({"action":"search","query":".*"})
    )
    .await
    .unwrap()
    .data
    .is_empty());
    assert!(invoke_list(
        &registry,
        ctx.clone(),
        json!({"action":"list","sessionId":"local","projectId":"other"})
    )
    .await
    .unwrap()
    .data
    .is_empty());
    for target in ["bob", "absent", "child", "retired"] {
        assert!(invoke_list(
            &registry,
            ctx.clone(),
            json!({"action":"list","sessionId":target})
        )
        .await
        .unwrap()
        .data
        .is_empty());
        let error = invoke_session::<talos_types::SessionToolReadResult>(
            &registry,
            ctx.clone(),
            json!({"action":"read","sessionId":target}),
        )
        .await
        .unwrap_err();
        assert!(error.is_code(ErrorCode::PermissionDenied), "{target}");
    }
    for (id, user, turn) in [
        ("source", "bob", "live"),
        ("source", "alice", "stale"),
        ("child", "alice", "turn"),
    ] {
        let forged = caller_context(&registry, id, user, turn);
        assert!(invoke_list(&registry, forged, json!({"action":"list"}))
            .await
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
    }

    let first = invoke_list(
        &registry,
        ctx.clone(),
        json!({"action":"search","projectId":"project","query":" titled ","limit":1}),
    )
    .await
    .unwrap();
    assert_eq!(first.data[0].session_id, "remote-workspace");
    let cursor = first.next_cursor.unwrap();
    let next = json!({"action":"search","projectId":"project","query":"titled","cursor":cursor});
    let last = invoke_list(&registry, ctx.clone(), next.clone())
        .await
        .unwrap();
    assert_eq!(last.data.len(), 1);
    assert_eq!(last.data[0].session_id, "local");
    assert!(last.next_cursor.is_none());
    for (context, args) in [
        (
            caller_context(&registry, "local", "alice", "turn"),
            next.clone(),
        ),
        (
            ctx.clone(),
            json!({"action":"list","cursor":cursor,"projectId":"project"}),
        ),
        (
            ctx.clone(),
            json!({"action":"search","cursor":cursor,"projectId":"project","query":"Session"}),
        ),
        (
            ctx,
            json!({"action":"search","cursor":cursor,"query":"titled"}),
        ),
    ] {
        assert!(invoke_list(&registry, context, args)
            .await
            .unwrap_err()
            .is_code(ErrorCode::InvalidCursor));
    }
    read_tests::finish_turn(&store, &source, "live", 0).await;
    store.clear(&source, 0).await.unwrap();
    seed_run(
        &store,
        &source,
        "new",
        None,
        SessionTreeIdentity::Primary,
        10,
    )
    .await;
    let new_ctx = caller_context(&registry, "source", "alice", "new");
    assert!(invoke_list(&registry, new_ctx, next)
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidCursor));
}

#[tokio::test]
async fn list_budget_preserves_every_id_across_pages() {
    let dir = tempfile::tempdir().unwrap();
    let (store, registry) = setup(&dir.path().join("execution.sqlite")).await;
    let ids: Vec<_> = (0..24)
        .map(|i| format!("{i:02}-{}", "x".repeat(180)))
        .collect();
    for id in &ids {
        seed_run(
            &store,
            &session_ctx(id, "alice", "ws"),
            "turn",
            None,
            SessionTreeIdentity::Primary,
            1,
        )
        .await;
    }
    let config = talos_config::AgentKernelConfig {
        tool_result_max_bytes: 4096,
        ..Default::default()
    };
    let ctx = registry
        .build_context(&ids[0], "alice", Some(Arc::new(config)))
        .with_turn_id("turn")
        .with_provider_kind(talos_types::AgentProviderKind::Kernel)
        .with_bound_agent_id("agent-1");
    let mut cursor: Option<String> = None;
    let mut seen = vec![];
    loop {
        let page = invoke_list(
            &registry,
            ctx.clone(),
            json!({"action":"list","cursor":cursor}),
        )
        .await
        .unwrap();
        assert!(!page.data.is_empty());
        assert!(page.data.len() < ids.len());
        seen.extend(page.data.into_iter().map(|item| item.session_id));
        assert!(seen.len() <= ids.len());
        cursor = page.next_cursor;
        if cursor.is_none() {
            break;
        }
    }
    assert_eq!(seen, ids);
}

#[tokio::test]
async fn isolated_execution_runtime_wires_session_tool_without_callbacks() {
    let dir = tempfile::tempdir().unwrap();
    let config = Config::default().with_runtime_paths(TalosPaths::from_home(dir.path().to_owned()));

    let runtime = ExecutionRuntime::build(
        config,
        SessionResources {
            attachment_reader: Arc::new(UnusedFiles),
            tool_image_store: Arc::new(UnusedFiles),
            session_owner: None,
        },
    )
    .await
    .unwrap();

    let s1 = session_ctx("exec-s1", "alice", "default");
    seed_run(
        &runtime.execution_store(),
        &s1,
        "turn-1",
        Some("proj-w"),
        SessionTreeIdentity::Primary,
        10,
    )
    .await;

    let registry = runtime.tool_registry();
    let ctx = caller_context(&registry, "exec-s1", "alice", "turn-1");
    let page = invoke_list(&registry, ctx, serde_json::json!({"action": "list"}))
        .await
        .unwrap();
    assert_eq!(
        page.data,
        vec![talos_types::SessionToolListItem {
            session_id: "exec-s1".into(),
            title: talos_types::DEFAULT_SESSION_TITLE.into(),
            has_active_turn: true,
        }]
    );
    assert_eq!(page.next_cursor, None);
    runtime.shutdown().await.unwrap();
}
