use super::*;

#[test]
fn internal_tool_failure_projects_only_reviewed_text_to_model_and_ui() {
    let error = TalosError::internal_with_source(
        "The tool output could not be decoded.",
        std::io::Error::other("SECRET_SQL /private/service.db"),
    );
    let outcome = ToolDispatchFailure::from(error).into_outcome();
    let rendered = format!("{outcome:?}");
    assert!(rendered.contains("The tool output could not be decoded."));
    assert!(!rendered.contains("SECRET_SQL"));
}

#[test]
fn tool_failure_envelopes_preserve_policy_and_default_runtime_semantics() {
    for (error, expected) in [
        (
            ToolDispatchFailure::from(TalosError::internal(
                "The tool output could not be decoded.",
            )),
            ToolOutputPayload::failure_structured("The tool output could not be decoded.", None)
                .envelope(),
        ),
        (
            ToolDispatchFailure::classified(
                TalosError::new(
                    talos_error::ErrorCode::PermissionDenied,
                    "The sandbox denied this tool operation.",
                ),
                talos_tools::TalosToolErrorKind::PermissionRejection,
                Some("sandbox_policy"),
            ),
            ToolOutputPayload::failure_structured(
                "The sandbox denied this tool operation.",
                Some(json!({
                    "error": "The sandbox denied this tool operation.",
                    "error_kind": "permission_rejection",
                    "gate_source": "sandbox_policy",
                })),
            )
            .envelope(),
        ),
    ] {
        let actual = error.into_outcome().envelope();
        assert_eq!(actual, expected);
    }
}
use crate::{AgentKernelEventPayload, ToolProgressKind, ToolStreamKey};
use async_trait::async_trait;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use talos_tools::spec::ToolBehaviorFlags;
use talos_tools::{register_core_local_tools, Tool, ToolContext, ToolOutputPayload, ToolRegistry};
use tokio::sync::{mpsc, Notify};
use tokio::time::{sleep, Duration};

fn test_kernel_config() -> Arc<AgentKernelConfig> {
    let workspace =
        std::env::temp_dir().join(format!("talos-agent-kernel-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).expect("test workspace should exist");
    Arc::new(AgentKernelConfig {
        workspace_dir: workspace.to_string_lossy().into_owned(),
        ..AgentKernelConfig::default()
    })
}

struct ObservedDelayTool {
    name: &'static str,
    concurrent: Arc<AtomicUsize>,
    max_concurrent: Arc<AtomicUsize>,
}

struct AgentIdentityTool {
    observed_agent_id: Arc<Mutex<Option<String>>>,
}

struct PermissionModeTool {
    observed_mode: Arc<Mutex<Option<talos_types::UserPermissionMode>>>,
}

struct PendingTool;

pub(super) struct CountingTool {
    pub(super) executions: Arc<AtomicUsize>,
}

struct CancellationAwareTool {
    started: Arc<Notify>,
}

struct CleanupUnconfirmedTool;

#[async_trait]
impl Tool for CleanupUnconfirmedTool {
    fn name(&self) -> &str {
        "Read"
    }

    fn description(&self) -> &str {
        "Report unconfirmed resource cleanup"
    }

    async fn execute_payload(
        &self,
        _input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        Err(TalosError::new(
            talos_error::ErrorCode::RunCleanupUnconfirmed,
            "request cancellation was not confirmed",
        ))
    }
}

#[async_trait]
impl Tool for CancellationAwareTool {
    fn name(&self) -> &str {
        "Read"
    }

    fn description(&self) -> &str {
        "Wait for Run cancellation"
    }

    async fn execute_payload(
        &self,
        _input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        self.started.notify_one();
        context
            .cancellation()
            .expect("Run cancellation should reach ToolContext")
            .requested()
            .await;
        Ok(ToolOutputPayload::success_text("cancelled"))
    }
}

#[async_trait]
impl Tool for PendingTool {
    fn name(&self) -> &str {
        "AskUserQuestion"
    }

    fn description(&self) -> &str {
        "Wait for user input"
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags {
            read_only: true,
            destructive: false,
            concurrency_safe: false,
            requires_user_interaction: true,
        }
    }

    async fn execute_payload(
        &self,
        _input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        unreachable!("pending tools execute through execute_outcome")
    }

    async fn execute_outcome(
        &self,
        input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolDispatchOutcome> {
        Ok(ToolDispatchOutcome::pending_dynamic(self.name(), input))
    }
}

#[async_trait]
impl Tool for CountingTool {
    fn name(&self) -> &str {
        "Read"
    }

    fn description(&self) -> &str {
        "Count executions"
    }

    async fn execute_payload(
        &self,
        _input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        self.executions.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutputPayload::success_text("executed"))
    }
}

#[async_trait]
impl Tool for PermissionModeTool {
    fn name(&self) -> &str {
        "Read"
    }

    fn description(&self) -> &str {
        "Observe the resolved permission mode"
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({ "type": "object", "additionalProperties": false }))
    }

    async fn execute_payload(
        &self,
        _input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        self.observed_mode
            .lock()
            .unwrap()
            .replace(context.sandbox_user_permission_mode());
        Ok(ToolOutputPayload::success_text("ok"))
    }
}

#[async_trait]
impl Tool for AgentIdentityTool {
    fn name(&self) -> &str {
        "Read"
    }

    fn description(&self) -> &str {
        "Observe the trusted Agent identity"
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({ "type": "object", "additionalProperties": false }))
    }

    async fn execute_payload(
        &self,
        _input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        self.observed_agent_id
            .lock()
            .unwrap()
            .replace(context.agent_id().unwrap_or_default().to_string());
        Ok(ToolOutputPayload::success_text("ok"))
    }
}

#[async_trait]
impl Tool for ObservedDelayTool {
    fn name(&self) -> &str {
        self.name
    }

    fn description(&self) -> &str {
        "Return the provided label after a configurable delay"
    }

    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags {
            read_only: self.name != "Write",
            destructive: self.name == "Write",
            concurrency_safe: self.name != "Write",
            requires_user_interaction: false,
        }
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({
            "type": "object",
            "required": ["label", "delay_ms"],
            "properties": {
                "label": { "type": "string" },
                "delay_ms": { "type": "integer" }
            }
        }))
    }

    async fn execute_payload(
        &self,
        input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let label = input
            .get("label")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string();
        let delay_ms = input
            .get("delay_ms")
            .and_then(Value::as_u64)
            .unwrap_or_default();
        let active = self.concurrent.fetch_add(1, Ordering::SeqCst) + 1;
        let _ = self.max_concurrent.fetch_max(active, Ordering::SeqCst);
        sleep(Duration::from_millis(delay_ms)).await;
        self.concurrent.fetch_sub(1, Ordering::SeqCst);
        Ok(ToolOutputPayload::success_text(label))
    }
}

#[tokio::test]
async fn tool_execution_context_propagates_the_trusted_agent_id() {
    let registry = Arc::new(ToolRegistry::new());
    let observed_agent_id = Arc::new(Mutex::new(None));
    registry.register(Arc::new(AgentIdentityTool {
        observed_agent_id: observed_agent_id.clone(),
    }));
    let execution_context = ToolExecutionContext {
        registration: None,
        browser_uploads: Vec::new(),
        session_id: "s1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: "reviewer".to_string(),
        workspace_id: "default".to_string(),
        user_id: "u1".to_string(),
        project_root: None,
        kernel_config: test_kernel_config(),
        dynamic_tool_results: HashMap::new(),
        user_action_responses: HashMap::new(),
        sandbox_approval_fingerprints: HashMap::new(),
        command_risk_assessor: None,
        run_tasks: crate::test_run_tasks(),
    };

    SequentialToolExecutor
        .execute(
            &execution_context,
            registry,
            &[ToolExecutionInput {
                call_id: "call-1".to_string(),
                tool_name: "Read".to_string(),
                arguments: json!({}),
            }],
        )
        .await
        .unwrap();

    assert_eq!(
        observed_agent_id.lock().unwrap().as_deref(),
        Some("reviewer")
    );
}

#[tokio::test]
async fn tool_execution_context_propagates_resolved_permission_mode() {
    let registry = Arc::new(ToolRegistry::new());
    let observed_mode = Arc::new(Mutex::new(None));
    registry.register(Arc::new(PermissionModeTool {
        observed_mode: observed_mode.clone(),
    }));
    let mut kernel_config = (*test_kernel_config()).clone();
    kernel_config.tools.sandbox_policy.user_permission_mode =
        talos_config::ToolUserPermissionModeConfig::AskForApproval;
    let execution_context = ToolExecutionContext {
        registration: None,
        browser_uploads: Vec::new(),
        session_id: "s1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: "reviewer".to_string(),
        workspace_id: "default".to_string(),
        user_id: "u1".to_string(),
        project_root: None,
        kernel_config: Arc::new(kernel_config),
        dynamic_tool_results: HashMap::new(),
        user_action_responses: HashMap::new(),
        sandbox_approval_fingerprints: HashMap::new(),
        command_risk_assessor: None,
        run_tasks: crate::test_run_tasks(),
    };

    SequentialToolExecutor
        .execute(
            &execution_context,
            registry,
            &[ToolExecutionInput {
                call_id: "call-mode".to_string(),
                tool_name: "Read".to_string(),
                arguments: json!({}),
            }],
        )
        .await
        .expect("tool execution should succeed");

    assert_eq!(
        *observed_mode.lock().unwrap(),
        Some(talos_types::UserPermissionMode::AskForApproval)
    );
}

#[tokio::test]
async fn sequential_executor_stops_after_pending_user_action() {
    let registry = Arc::new(ToolRegistry::new());
    let executions = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(PendingTool));
    registry.register(Arc::new(CountingTool {
        executions: executions.clone(),
    }));
    let execution_context = test_execution_context();
    let calls = pending_then_counting_calls();

    let outputs = SequentialToolExecutor
        .execute(&execution_context, registry, &calls)
        .await
        .expect("tool execution should stop cleanly");

    assert_eq!(outputs.len(), 1);
    assert!(outputs[0].outcome.pending().is_some());
    assert!(outputs[0]
        .metrics
        .as_ref()
        .unwrap()
        .execution_duration_ms
        .is_some());
    assert_eq!(executions.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn streaming_scheduler_stops_queued_calls_after_pending_user_action() {
    let registry = Arc::new(ToolRegistry::new());
    let executions = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(PendingTool));
    registry.register(Arc::new(CountingTool {
        executions: executions.clone(),
    }));
    let mut scheduler = StreamingToolScheduler::new(
        ToolExecutionMode::Sequential,
        1,
        test_execution_context(),
        registry,
        None,
    );
    for (index, call) in pending_then_counting_calls().into_iter().enumerate() {
        scheduler
            .push_call(ToolStreamKey { round: 0, index }, call)
            .await
            .expect("tool should schedule");
    }

    let completed = scheduler
        .next_completed()
        .await
        .expect("scheduler should finish")
        .expect("pending tool should complete");

    assert!(!scheduler.has_running());
    assert!(completed.output.outcome.pending().is_some());
    assert!(completed
        .output
        .metrics
        .as_ref()
        .unwrap()
        .execution_duration_ms
        .is_some());
    assert_eq!(executions.load(Ordering::SeqCst), 0);
    assert_eq!(scheduler.pending_calls.len(), 1);
    assert_eq!(scheduler.pending_calls[0].input.call_id, "call-counting");
}

pub(super) fn test_execution_context() -> ToolExecutionContext {
    ToolExecutionContext {
        registration: None,
        browser_uploads: Vec::new(),
        session_id: "s1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: "agent-1".to_string(),
        workspace_id: "default".to_string(),
        user_id: "u1".to_string(),
        project_root: None,
        kernel_config: test_kernel_config(),
        dynamic_tool_results: HashMap::new(),
        user_action_responses: HashMap::new(),
        sandbox_approval_fingerprints: HashMap::new(),
        command_risk_assessor: None,
        run_tasks: crate::test_run_tasks(),
    }
}

#[tokio::test]
async fn run_cancellation_settles_a_registered_tool_task() {
    let control = Arc::new(talos_run_control::ActiveRunControl::new(
        talos_types::AgentTurnRef::new("s1", "turn-1"),
    ));
    let mut execution_context = test_execution_context();
    execution_context.run_tasks = control.tasks();
    let started = Arc::new(Notify::new());
    let registry = Arc::new(ToolRegistry::new());
    registry.register(Arc::new(CancellationAwareTool {
        started: started.clone(),
    }));
    let execution_task = tokio::spawn({
        let registry = registry.clone();
        async move {
            SequentialToolExecutor
                .execute(
                    &execution_context,
                    registry,
                    &[ToolExecutionInput {
                        call_id: "call-cancel".to_string(),
                        tool_name: "Read".to_string(),
                        arguments: json!({}),
                    }],
                )
                .await
        }
    });
    started.notified().await;

    let settlement = control
        .settle(talos_run_control::RunTermination::Cancelled {
            policy: talos_run_control::CancellationPolicy {
                grace: Duration::from_secs(1),
            },
        })
        .await;

    assert_eq!(
        settlement,
        talos_run_control::Settlement {
            kind: talos_run_control::SettlementKind::Cancelled(
                talos_run_control::CancellationMode::Cooperative,
            ),
            cleanup: talos_run_control::CleanupReport::Confirmed,
        }
    );
    assert_eq!(execution_task.await.unwrap().unwrap().len(), 1);
}

#[tokio::test]
async fn unconfirmed_tool_cleanup_is_preserved_in_run_settlement() {
    let control = Arc::new(talos_run_control::ActiveRunControl::new(
        talos_types::AgentTurnRef::new("s1", "turn-1"),
    ));
    let mut execution_context = test_execution_context();
    execution_context.run_tasks = control.tasks();
    let registry = Arc::new(ToolRegistry::new());
    registry.register(Arc::new(CleanupUnconfirmedTool));

    let outputs = SequentialToolExecutor
        .execute(
            &execution_context,
            registry,
            &[ToolExecutionInput {
                call_id: "call-unconfirmed".to_string(),
                tool_name: "Read".to_string(),
                arguments: json!({}),
            }],
        )
        .await
        .unwrap();
    let settlement = control
        .settle(talos_run_control::RunTermination::Completed {
            timeout: Duration::from_secs(1),
        })
        .await;

    assert_eq!(outputs.len(), 1);
    assert_eq!(
        settlement.cleanup,
        talos_run_control::CleanupReport::Unconfirmed {
            count: 1,
            failures: vec![talos_run_control::CleanupFailure::OwnerUnconfirmed],
        }
    );
}

#[tokio::test]
async fn forced_child_interrupt_does_not_block_parent_settlement() {
    use talos_error::{ApiError, ErrorCode};
    use talos_run_control::{
        ActiveRunControl, CancellationMode, CancellationPolicy, CleanupReport, RunTaskCompletion,
        RunTermination, SettlementKind,
    };
    use talos_tools::{register_subagent_tools, AgentControl, AgentControlFuture};
    use talos_types::{
        AgentTreeSnapshot, AgentTurnRef, FollowUpSubagentRequest, InterruptSubagentRequest,
        ListSubagentsRequest, SendMessageResult, SendSubagentMessageRequest, SpawnSubagentRequest,
        SubagentSnapshot, SubagentSpawnResult, WaitSubagentRequest,
    };

    struct ChildControl(Arc<ActiveRunControl>);

    impl AgentControl for ChildControl {
        fn interrupt(
            &self,
            _request: InterruptSubagentRequest,
        ) -> AgentControlFuture<'_, SubagentSnapshot> {
            Box::pin(async move {
                let child = self
                    .0
                    .settle(RunTermination::Cancelled {
                        policy: CancellationPolicy {
                            grace: Duration::ZERO,
                        },
                    })
                    .await;
                assert_eq!(
                    child.kind,
                    SettlementKind::Cancelled(CancellationMode::Forced)
                );
                assert!(matches!(
                    child.cleanup,
                    CleanupReport::Unconfirmed { count: 1, .. }
                ));
                Err(TalosError::new(
                    ErrorCode::RunCleanupUnconfirmed,
                    "Subagent cleanup is unconfirmed for 1 task(s)",
                ))
            })
        }

        fn spawn(&self, _: SpawnSubagentRequest) -> AgentControlFuture<'_, SubagentSpawnResult> {
            unreachable!()
        }

        fn send_message(
            &self,
            _: SendSubagentMessageRequest,
        ) -> AgentControlFuture<'_, SendMessageResult> {
            unreachable!()
        }

        fn wait(&self, _: WaitSubagentRequest) -> AgentControlFuture<'_, SubagentSnapshot> {
            unreachable!()
        }

        fn follow_up(
            &self,
            _: FollowUpSubagentRequest,
        ) -> AgentControlFuture<'_, SubagentSnapshot> {
            unreachable!()
        }

        fn list(&self, _: ListSubagentsRequest) -> AgentControlFuture<'_, AgentTreeSnapshot> {
            unreachable!()
        }
    }

    let child = Arc::new(ChildControl(Arc::new(ActiveRunControl::new(
        AgentTurnRef::new("child-session", "child-turn"),
    ))));
    let child_task = child
        .0
        .tasks()
        .spawn(|_| std::future::pending::<RunTaskCompletion<()>>())
        .unwrap();
    let parent = Arc::new(ActiveRunControl::new(AgentTurnRef::new("s1", "turn-1")));
    let mut execution_context = test_execution_context();
    execution_context.run_tasks = parent.tasks();
    let registry = Arc::new(ToolRegistry::new());
    register_subagent_tools(&registry);
    registry.set_agent_control(child);
    let outputs = SequentialToolExecutor
        .execute(
            &execution_context,
            registry,
            &[ToolExecutionInput {
                call_id: "interrupt-child".to_string(),
                tool_name: "interrupt_agent".to_string(),
                arguments: json!({ "target": { "type": "directChild", "name": "child" } }),
            }],
        )
        .await
        .unwrap();
    let [output] = outputs.as_slice() else {
        panic!("expected one interrupt result");
    };
    assert!(child_task.await.unwrap_err().is_cancelled());
    let parent_result = parent
        .settle(RunTermination::Completed {
            timeout: Duration::from_secs(1),
        })
        .await;
    assert_eq!(parent_result.cleanup, CleanupReport::Confirmed);
    assert!(output.is_error);
    let payload = output.outcome.payload().unwrap();
    let value = payload.structured_content().unwrap();
    let error = serde_json::from_value::<ApiError>(value.clone()).unwrap();
    assert_eq!(error.code, ErrorCode::RunCleanupUnconfirmed);
    assert_eq!(
        payload.envelope().content_items,
        [talos_types::talos::TalosContentItem::Json {
            value: value.clone().into()
        }]
    );
}

#[tokio::test]
async fn runtime_carries_session_workspace_and_project_into_sandbox_environment() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let session_workspace = root.join("session-workspace");
    let project = root.join("project");
    std::fs::create_dir_all(&session_workspace).expect("session workspace should be created");
    std::fs::create_dir_all(&project).expect("project root should be created");
    let config = AgentKernelConfig {
        workspace_dir: session_workspace.to_string_lossy().into_owned(),
        ..Default::default()
    };
    let mut execution_context = test_execution_context();
    execution_context.kernel_config = Arc::new(config);
    execution_context.project_root = Some(project.clone());
    let registry = ToolRegistry::new();

    let context = build_tool_context(&execution_context, &registry, "call-1", None)
        .await
        .expect("tool context should be built");
    let environment = context
        .sandbox_environment()
        .expect("sandbox environment should be attached");

    let expected_workspace_roots = [
        talos_tools::AbsolutePathBuf::new(
            session_workspace
                .canonicalize()
                .expect("session workspace should canonicalize"),
        )
        .expect("session workspace should be absolute"),
        talos_tools::AbsolutePathBuf::new(
            project
                .canonicalize()
                .expect("project root should canonicalize"),
        )
        .expect("project root should be absolute"),
    ]
    .into_iter()
    .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        environment
            .workspace_roots
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        expected_workspace_roots
    );
    assert!(environment.workspace_roots.iter().all(|workspace_root| {
        environment.readable_roots.iter().any(|readable_root| {
            workspace_root
                .as_path()
                .starts_with(readable_root.as_path())
        })
    }));
    assert!(environment.denied_roots.iter().any(|denied_root| {
        denied_root.as_path().file_name() == Some(std::ffi::OsStr::new(".env"))
    }));
    std::fs::remove_dir_all(root).expect("sandbox fixtures should be removed");
}

#[test]
fn runtime_readable_roots_cover_the_host_file_system() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("runtime root should be created");
    let workspace = talos_tools::AbsolutePathBuf::new(
        workspace
            .canonicalize()
            .expect("workspace should canonicalize"),
    )
    .expect("workspace should be absolute");

    let roots = resolve_runtime_readable_roots(std::slice::from_ref(&workspace));
    let expected = talos_tools::AbsolutePathBuf::new(
        workspace
            .as_path()
            .ancestors()
            .last()
            .expect("workspace must have a file-system root")
            .to_path_buf(),
    )
    .expect("file-system root should be absolute");

    assert_eq!(roots, vec![expected]);
    std::fs::remove_dir_all(root).expect("sandbox fixtures should be removed");
}

fn pending_then_counting_calls() -> Vec<ToolExecutionInput> {
    vec![
        ToolExecutionInput {
            call_id: "call-pending".to_string(),
            tool_name: "AskUserQuestion".to_string(),
            arguments: json!({ "value": "input" }),
        },
        ToolExecutionInput {
            call_id: "call-counting".to_string(),
            tool_name: "Read".to_string(),
            arguments: json!({}),
        },
    ]
}

#[tokio::test]
async fn test_parallel_tool_executor_preserves_input_order() {
    let registry = Arc::new(ToolRegistry::new());
    let concurrent = Arc::new(AtomicUsize::new(0));
    let max_concurrent = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(ObservedDelayTool {
        name: "Read",
        concurrent: concurrent.clone(),
        max_concurrent: max_concurrent.clone(),
    }));
    let executor = ParallelToolExecutor;
    let execution_context = ToolExecutionContext {
        registration: None,
        browser_uploads: Vec::new(),
        session_id: "s1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: "agent-1".to_string(),
        workspace_id: "default".to_string(),
        user_id: "u1".to_string(),
        project_root: None,
        kernel_config: test_kernel_config(),
        dynamic_tool_results: HashMap::new(),
        user_action_responses: HashMap::new(),
        sandbox_approval_fingerprints: HashMap::new(),
        command_risk_assessor: None,
        run_tasks: crate::test_run_tasks(),
    };
    let calls = vec![
        ToolExecutionInput {
            call_id: "call_1".to_string(),
            tool_name: "Read".to_string(),
            arguments: json!({
                "label": "first",
                "delay_ms": 50
            }),
        },
        ToolExecutionInput {
            call_id: "call_2".to_string(),
            tool_name: "Read".to_string(),
            arguments: json!({
                "label": "second",
                "delay_ms": 1
            }),
        },
    ];

    let outputs = executor
        .execute(&execution_context, registry, &calls)
        .await
        .expect("parallel execution should succeed");

    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0].call_id, "call_1");
    assert_eq!(outputs[1].call_id, "call_2");
    assert_eq!(outputs[0].tool_name, "Read");
    assert_eq!(outputs[1].tool_name, "Read");
    assert!(max_concurrent.load(Ordering::SeqCst) >= 2);
    for output in &outputs {
        let metrics = output.metrics.as_ref().expect("completed task metrics");
        assert!(metrics.queued_at_ms.is_some());
        assert!(metrics.started_at_ms.is_some());
        assert!(metrics.finished_at_ms.is_some());
        assert!(metrics.queue_duration_ms.is_some());
        assert!(metrics.execution_duration_ms.unwrap() > 0.0);
    }
}

#[tokio::test]
async fn test_parallel_tool_executor_falls_back_for_mutating_batch() {
    let registry = Arc::new(ToolRegistry::new());
    let concurrent = Arc::new(AtomicUsize::new(0));
    let max_concurrent = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(ObservedDelayTool {
        name: "Read",
        concurrent: concurrent.clone(),
        max_concurrent: max_concurrent.clone(),
    }));
    registry.register(Arc::new(ObservedDelayTool {
        name: "Write",
        concurrent,
        max_concurrent: max_concurrent.clone(),
    }));

    let executor = ParallelToolExecutor;
    let execution_context = ToolExecutionContext {
        registration: None,
        browser_uploads: Vec::new(),
        session_id: "s1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: "agent-1".to_string(),
        workspace_id: "default".to_string(),
        user_id: "u1".to_string(),
        project_root: None,
        kernel_config: test_kernel_config(),
        dynamic_tool_results: HashMap::new(),
        user_action_responses: HashMap::new(),
        sandbox_approval_fingerprints: HashMap::new(),
        command_risk_assessor: None,
        run_tasks: crate::test_run_tasks(),
    };
    let calls = vec![
        ToolExecutionInput {
            call_id: "call_1".to_string(),
            tool_name: "Read".to_string(),
            arguments: json!({
                "label": "read",
                "delay_ms": 50
            }),
        },
        ToolExecutionInput {
            call_id: "call_2".to_string(),
            tool_name: "Write".to_string(),
            arguments: json!({
                "label": "write",
                "delay_ms": 50
            }),
        },
    ];

    let outputs = executor
        .execute(&execution_context, registry, &calls)
        .await
        .expect("mixed batch execution should succeed");

    assert_eq!(outputs.len(), 2);
    assert_eq!(outputs[0].call_id, "call_1");
    assert_eq!(outputs[1].call_id, "call_2");
    assert_eq!(max_concurrent.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn test_streaming_scheduler_forwards_tool_progress() {
    let registry = Arc::new(ToolRegistry::new());
    register_core_local_tools(&registry);
    let (stream_tx, mut stream_rx) = mpsc::channel(16);
    let execution_context = ToolExecutionContext {
        registration: None,
        browser_uploads: Vec::new(),
        session_id: "s1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: "agent-1".to_string(),
        workspace_id: "default".to_string(),
        user_id: "u1".to_string(),
        project_root: None,
        kernel_config: test_kernel_config(),
        dynamic_tool_results: HashMap::new(),
        user_action_responses: HashMap::new(),
        sandbox_approval_fingerprints: HashMap::new(),
        command_risk_assessor: None,
        run_tasks: crate::test_run_tasks(),
    };
    let mut scheduler = StreamingToolScheduler::new(
        ToolExecutionMode::Sequential,
        1,
        execution_context,
        registry,
        Some(stream_tx),
    );

    scheduler
        .push_call(
            ToolStreamKey { round: 0, index: 0 },
            ToolExecutionInput {
                call_id: "call_progress".to_string(),
                tool_name: "Bash".to_string(),
                arguments: json!({
                    "command": "printf 'hello from progress\\n'",
                }),
            },
        )
        .await
        .expect("tool should schedule");
    let completed = scheduler
        .next_completed()
        .await
        .expect("scheduler should finish")
        .expect("tool should complete");

    assert!(!scheduler.has_running());
    assert!(!completed.output.is_error);
    let mut saw_tool_progress = false;
    while let Ok(event) = stream_rx.try_recv() {
        if let AgentKernelEventPayload::ToolProgressDelta(data) = event.payload {
            if data.call_id == "call_progress"
                && data.progress_kind == ToolProgressKind::Stdout
                && data.message.contains("hello from progress")
            {
                saw_tool_progress = true;
            }
        }
    }
    assert!(saw_tool_progress);
}

#[tokio::test]
async fn test_streaming_scheduler_limits_parallel_safe_tools() {
    let registry = Arc::new(ToolRegistry::new());
    let concurrent = Arc::new(AtomicUsize::new(0));
    let max_concurrent = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(ObservedDelayTool {
        name: "Read",
        concurrent: concurrent.clone(),
        max_concurrent: max_concurrent.clone(),
    }));
    let execution_context = ToolExecutionContext {
        registration: None,
        browser_uploads: Vec::new(),
        session_id: "s1".to_string(),
        turn_id: "turn-1".to_string(),
        agent_id: "agent-1".to_string(),
        workspace_id: "default".to_string(),
        user_id: "u1".to_string(),
        project_root: None,
        kernel_config: test_kernel_config(),
        dynamic_tool_results: HashMap::new(),
        user_action_responses: HashMap::new(),
        sandbox_approval_fingerprints: HashMap::new(),
        command_risk_assessor: None,
        run_tasks: crate::test_run_tasks(),
    };
    let (stream_tx, mut stream_rx) = mpsc::channel(32);
    let mut scheduler = StreamingToolScheduler::new(
        ToolExecutionMode::Parallel,
        2,
        execution_context,
        registry,
        Some(stream_tx),
    );

    for index in 0..4 {
        scheduler
            .push_call(
                ToolStreamKey { round: 0, index },
                ToolExecutionInput {
                    call_id: format!("call_{index}"),
                    tool_name: "Read".to_string(),
                    arguments: json!({
                        "label": format!("read-{index}"),
                        "delay_ms": 25
                    }),
                },
            )
            .await
            .expect("tool should schedule");
    }
    let mut completed_count = 0;
    while scheduler
        .next_completed()
        .await
        .expect("tools should finish")
        .is_some()
    {
        completed_count += 1;
    }

    assert_eq!(completed_count, 4);
    assert_eq!(max_concurrent.load(Ordering::SeqCst), 2);
    let mut wait_notices = Vec::new();
    while let Ok(event) = stream_rx.try_recv() {
        match event.payload {
            AgentKernelEventPayload::ToolProgressDelta(data)
                if data.progress_kind == ToolProgressKind::Status =>
            {
                wait_notices.push((data.call_id, data.message));
            }
            _ => {}
        }
    }
    assert_eq!(
        wait_notices,
        [
            (
                "call_2".to_string(),
                "waiting for execution slot".to_string()
            ),
            (
                "call_3".to_string(),
                "waiting for execution slot".to_string()
            ),
        ]
    );
}

#[tokio::test]
async fn checkout_change_updates_later_tool_directory_and_sandbox_roots() {
    struct Checkout(std::sync::RwLock<PathBuf>);
    impl talos_tools::WorktreeControl for Checkout {
        fn execute(
            &self,
            _: String,
            _: talos_types::WorktreeRequest,
        ) -> talos_tools::WorktreeUpdateStream {
            unreachable!("This regression observes checkout snapshots before dispatch.");
        }
        fn current_checkout<'a>(
            &'a self,
            _: &'a str,
            _: &'a str,
        ) -> talos_tools::CheckoutFuture<'a> {
            Box::pin(async move { Ok(Some(self.0.read().unwrap().clone())) })
        }
    }
    let directory = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    std::fs::create_dir(&directory).unwrap();
    let root = directory.canonicalize().unwrap();
    let workspace = root.join("workspace");
    let original = root.join("original");
    let linked = root.join("linked");
    for path in [&workspace, &original, &linked] {
        std::fs::create_dir(path).unwrap();
    }
    let mut execution = test_execution_context();
    execution.kernel_config = Arc::new(AgentKernelConfig {
        workspace_dir: workspace.to_string_lossy().into_owned(),
        ..Default::default()
    });
    execution.project_root = Some(original.clone());
    let checkout = Arc::new(Checkout(std::sync::RwLock::new(original.clone())));
    let registry = ToolRegistry::new();
    registry.set_worktree_control(checkout.clone());
    let before = build_tool_context(&execution, &registry, "before", None)
        .await
        .unwrap();
    assert_eq!(before.project_root(), Some(original.clone()));
    *checkout.0.write().unwrap() = linked.clone();
    let after = build_tool_context(&execution, &registry, "after", None)
        .await
        .unwrap();
    assert_eq!(after.project_root(), Some(linked.clone()));
    let roots = &after.sandbox_environment().unwrap().workspace_roots;
    assert!(roots.iter().any(|path| path.as_path() == linked));
    assert!(!roots.iter().any(|path| path.as_path() == original));
    std::fs::remove_dir_all(root).unwrap();
}
