use super::*;
use crate::{AgentKernelEventPayload, ToolProgressKind, ToolStreamKey};
use async_trait::async_trait;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use talos_tools::spec::ToolBehaviorFlags;
use talos_tools::{register_core_local_tools, Tool, ToolContext, ToolOutputPayload, ToolRegistry};
use tokio::sync::{mpsc, Notify};
use tokio::time::{sleep, Duration};

#[test]
fn internal_tool_failure_projects_only_reviewed_text_to_model_and_ui() {
    let error = TalosError::internal_with_source(
        "The tool output could not be decoded.",
        std::io::Error::other("SECRET_SQL /private/service.db"),
    );
    let rendered = format!("{:?}", ToolDispatchFailure::from(error).into_outcome());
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
        assert_eq!(error.into_outcome().envelope(), expected);
    }
}

fn test_kernel_config() -> Arc<AgentKernelConfig> {
    let workspace =
        std::env::temp_dir().join(format!("talos-agent-kernel-test-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&workspace).expect("test workspace should exist");
    Arc::new(AgentKernelConfig {
        workspace_dir: workspace.to_string_lossy().into_owned(),
        ..AgentKernelConfig::default()
    })
}

fn tool_call(call_id: &str, tool_name: &str, arguments: Value) -> ToolExecutionInput {
    ToolExecutionInput {
        call_id: call_id.to_string(),
        tool_name: tool_name.to_string(),
        arguments,
    }
}

fn abs_canonical(path: &std::path::Path) -> talos_tools::AbsolutePathBuf {
    talos_tools::AbsolutePathBuf::new(path.canonicalize().expect("path should canonicalize"))
        .expect("path should be absolute")
}

struct ObservedDelayTool {
    name: &'static str,
    concurrent: Arc<AtomicUsize>,
    max_concurrent: Arc<AtomicUsize>,
}

type ObservedIdentity = Option<(talos_types::AgentProviderKind, Option<String>)>;

struct AgentIdentityTool(Arc<Mutex<ObservedIdentity>>);
struct PermissionModeTool(Arc<Mutex<Option<talos_types::UserPermissionMode>>>);
struct PendingTool;
pub(super) struct CountingTool {
    pub(super) executions: Arc<AtomicUsize>,
}
struct CancellationAwareTool(Arc<Notify>);
struct CleanupUnconfirmedTool;

#[async_trait]
impl Tool for CleanupUnconfirmedTool {
    fn name(&self) -> &str {
        "Read"
    }
    fn description(&self) -> &str {
        "Report unconfirmed resource cleanup"
    }
    async fn execute_payload(&self, _: Value, _: ToolContext) -> TalosResult<ToolOutputPayload> {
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
    async fn execute_payload(&self, _: Value, ctx: ToolContext) -> TalosResult<ToolOutputPayload> {
        self.0.notify_one();
        ctx.cancellation()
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
    async fn execute_payload(&self, _: Value, _: ToolContext) -> TalosResult<ToolOutputPayload> {
        unreachable!("pending tools execute through execute_outcome")
    }
    async fn execute_outcome(
        &self,
        input: Value,
        _: ToolContext,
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
    async fn execute_payload(&self, _: Value, _: ToolContext) -> TalosResult<ToolOutputPayload> {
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
    async fn execute_payload(&self, _: Value, ctx: ToolContext) -> TalosResult<ToolOutputPayload> {
        self.0
            .lock()
            .unwrap()
            .replace(ctx.sandbox_user_permission_mode());
        Ok(ToolOutputPayload::success_text("ok"))
    }
}

#[async_trait]
impl Tool for AgentIdentityTool {
    fn aliases(&self) -> &'static [&'static str] {
        &["read"]
    }
    fn name(&self) -> &str {
        "Read"
    }
    fn description(&self) -> &str {
        "Observe the trusted Agent identity"
    }
    fn parameters_schema(&self) -> Option<Value> {
        Some(json!({ "type": "object", "additionalProperties": false }))
    }
    async fn execute_payload(&self, _: Value, ctx: ToolContext) -> TalosResult<ToolOutputPayload> {
        let caller = ctx.trusted_caller(talos_error::ErrorCode::ToolExecutionFailed, "missing")?;
        self.0
            .lock()
            .unwrap()
            .replace((caller.provider_kind, caller.bound_agent_id));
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
        _: ToolContext,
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
async fn tool_execution_context_propagates_the_trusted_identity() {
    let registry = Arc::new(ToolRegistry::new());
    let observed = Arc::new(Mutex::new(None));
    registry.register(Arc::new(AgentIdentityTool(observed.clone())));
    let ctx = ToolExecutionContext {
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: Some("reviewer".to_string()),
        ..test_execution_context()
    };
    ToolExecutionMode::Sequential
        .execute(
            &ctx,
            registry,
            &[tool_call("call-1", "Read", json!({}))],
            None,
        )
        .await
        .unwrap();
    assert_eq!(
        observed.lock().unwrap().as_ref(),
        Some(&(
            talos_types::AgentProviderKind::Kernel,
            Some("reviewer".to_string()),
        ))
    );
}

#[tokio::test]
async fn resume_checks_the_resolved_tool_name_before_dispatching_an_alias() {
    let registry = Arc::new(ToolRegistry::new());
    let observed = Arc::new(Mutex::new(None));
    registry.register(Arc::new(AgentIdentityTool(observed.clone())));
    let mut ctx = test_execution_context();
    let call = tool_call("alias", "read", json!({}));
    assert_eq!(
        call.build_invocation(registry.as_ref()).unwrap().tool_name,
        "Read"
    );
    ctx.unavailable_tools.insert("Read".into());
    let outputs = ToolExecutionMode::Sequential
        .execute(&ctx, registry, &[call], None)
        .await
        .unwrap();
    assert!(outputs[0].is_error);
    assert!(observed.lock().unwrap().is_none());
}

#[tokio::test]
async fn tool_execution_context_propagates_resolved_permission_mode() {
    let registry = Arc::new(ToolRegistry::new());
    let observed = Arc::new(Mutex::new(None));
    registry.register(Arc::new(PermissionModeTool(observed.clone())));
    let mut kernel_config = (*test_kernel_config()).clone();
    kernel_config.tools.sandbox_policy.user_permission_mode =
        talos_config::ToolUserPermissionModeConfig::AskForApproval;
    let ctx = ToolExecutionContext {
        bound_agent_id: Some("reviewer".to_string()),
        kernel_config: Arc::new(kernel_config),
        ..test_execution_context()
    };
    ToolExecutionMode::Sequential
        .execute(
            &ctx,
            registry,
            &[tool_call("call-mode", "Read", json!({}))],
            None,
        )
        .await
        .expect("tool execution should succeed");
    assert_eq!(
        *observed.lock().unwrap(),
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
    let outputs = ToolExecutionMode::Sequential
        .execute(
            &test_execution_context(),
            registry,
            &pending_then_counting_calls(),
            None,
        )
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
            .expect("schedule");
    }
    let completed = scheduler
        .next_completed()
        .await
        .expect("finish")
        .expect("pending");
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
        provider_kind: talos_types::AgentProviderKind::Kernel,
        bound_agent_id: None,
        workspace_id: "default".to_string(),
        user_id: "u1".to_string(),
        project_root: None,
        kernel_config: test_kernel_config(),
        user_action_responses: HashMap::new(),
        unavailable_tools: Default::default(),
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
    registry.register(Arc::new(CancellationAwareTool(started.clone())));
    let execution_task = tokio::spawn({
        let registry = registry.clone();
        async move {
            ToolExecutionMode::Sequential
                .execute(
                    &execution_context,
                    registry,
                    &[tool_call("call-cancel", "Read", json!({}))],
                    None,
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
async fn cancellation_settles_a_serial_dispatch_while_the_reader_is_still_active() {
    let control = Arc::new(talos_run_control::ActiveRunControl::new(
        talos_types::AgentTurnRef::new("s1", "turn-1"),
    ));
    let mut context = test_execution_context();
    context.run_tasks = control.tasks();
    let registry = Arc::new(ToolRegistry::new());
    let executions = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(CountingTool {
        executions: executions.clone(),
    }));
    let mut scheduler =
        StreamingToolScheduler::new(ToolExecutionMode::Sequential, 1, context, registry, None);
    let reader = scheduler.active.clone().read_owned().await;
    scheduler
        .push_call(
            ToolStreamKey { round: 0, index: 0 },
            tool_call("serial", "Read", json!({})),
        )
        .await
        .unwrap();
    // Tokio queues a writer ahead of new readers. Keep the first read open
    // until cancellation has settled the actual registered dispatch.
    tokio::time::timeout(Duration::from_secs(3), async {
        while scheduler.active.try_read().is_ok() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let settlement = control
        .settle(talos_run_control::RunTermination::Cancelled {
            policy: talos_run_control::CancellationPolicy {
                grace: Duration::from_secs(1),
            },
        })
        .await;
    assert_eq!(
        settlement.cleanup,
        talos_run_control::CleanupReport::Confirmed
    );
    assert_eq!(
        settlement.kind,
        talos_run_control::SettlementKind::Cancelled(
            talos_run_control::CancellationMode::Cooperative
        )
    );
    drop(reader);
    let completed = scheduler.next_completed().await.unwrap().unwrap();
    assert_eq!(completed.output.call_id, "serial");
    assert_eq!(executions.load(Ordering::SeqCst), 0);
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
    let outputs = ToolExecutionMode::Sequential
        .execute(
            &execution_context,
            registry,
            &[tool_call("call-unconfirmed", "Read", json!({}))],
            None,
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
            _: InterruptSubagentRequest,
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
    let outputs = ToolExecutionMode::Sequential
        .execute(
            &execution_context,
            registry,
            &[tool_call(
                "interrupt-child",
                "interrupt_agent",
                json!({ "target": { "type": "directChild", "name": "child" } }),
            )],
            None,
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
    assert_eq!(
        serde_json::from_value::<ApiError>(value.clone())
            .unwrap()
            .code,
        ErrorCode::RunCleanupUnconfirmed
    );
    assert_eq!(
        payload.envelope().content_items,
        [talos_types::talos::TalosContentItem::Json {
            value: value.clone().into()
        }]
    );
}

#[test]
fn runtime_restores_the_env_mask_after_deletion() {
    let home = PathBuf::from(&test_kernel_config().workspace_dir);
    let env_file = TalosPaths::from_home(home.clone()).env_file;
    std::fs::write(&env_file, "TALOS_TEST=keep").unwrap();
    let expected = vec![abs_canonical(&env_file)];
    assert_eq!(resolve_runtime_denied_roots(&env_file).unwrap(), expected);
    assert_eq!(
        std::fs::read_to_string(&env_file).unwrap(),
        "TALOS_TEST=keep"
    );

    std::fs::remove_file(&env_file).unwrap();
    assert_eq!(resolve_runtime_denied_roots(&env_file).unwrap(), expected);
    assert_eq!(std::fs::metadata(&env_file).unwrap().len(), 0);

    // A regular file in place of the home directory makes creation fail on every platform.
    assert!(resolve_runtime_denied_roots(&env_file.join(".env")).is_err());

    std::fs::remove_file(&env_file).unwrap();
    std::fs::create_dir(&env_file).unwrap();
    assert!(resolve_runtime_denied_roots(&env_file).is_err());
    std::fs::remove_dir_all(home).unwrap();
}

#[tokio::test]
async fn runtime_carries_session_workspace_and_project_into_sandbox_environment() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let session_workspace = root.join("session-workspace");
    let project = root.join("project");
    std::fs::create_dir_all(&session_workspace).expect("session workspace");
    std::fs::create_dir_all(&project).expect("project root");
    let mut execution_context = test_execution_context();
    execution_context.kernel_config = Arc::new(AgentKernelConfig {
        workspace_dir: session_workspace.to_string_lossy().into_owned(),
        ..Default::default()
    });
    execution_context.project_root = Some(project.clone());
    let context = build_tool_context(&execution_context, &ToolRegistry::new(), "call-1", None)
        .await
        .expect("tool context should be built");
    let environment = context.sandbox_environment().expect("sandbox env");
    let expected_workspace_roots: std::collections::BTreeSet<_> =
        [abs_canonical(&session_workspace), abs_canonical(&project)]
            .into_iter()
            .collect();
    assert_eq!(
        environment
            .workspace_roots
            .iter()
            .cloned()
            .collect::<std::collections::BTreeSet<_>>(),
        expected_workspace_roots
    );
    assert!(environment.workspace_roots.iter().all(|ws| {
        environment
            .readable_roots
            .iter()
            .any(|rd| ws.as_path().starts_with(rd.as_path()))
    }));
    assert!(environment
        .denied_roots
        .iter()
        .any(|d| d.as_path().file_name() == Some(std::ffi::OsStr::new(".env"))));
    std::fs::remove_dir_all(root).expect("sandbox fixtures should be removed");
}

#[test]
fn runtime_readable_roots_cover_the_host_file_system() {
    let root = std::env::temp_dir().join(uuid::Uuid::new_v4().to_string());
    let workspace = root.join("workspace");
    std::fs::create_dir_all(&workspace).expect("runtime root should be created");
    let workspace = abs_canonical(&workspace);
    let roots = resolve_runtime_readable_roots(std::slice::from_ref(&workspace));
    let expected = talos_tools::AbsolutePathBuf::new(
        workspace
            .as_path()
            .ancestors()
            .last()
            .expect("fs root")
            .to_path_buf(),
    )
    .expect("file-system root should be absolute");
    assert_eq!(roots, vec![expected]);
    std::fs::remove_dir_all(root).expect("sandbox fixtures should be removed");
}

fn pending_then_counting_calls() -> Vec<ToolExecutionInput> {
    vec![
        tool_call(
            "call-pending",
            "AskUserQuestion",
            json!({ "value": "input" }),
        ),
        tool_call("call-counting", "Read", json!({})),
    ]
}

fn delay_registry(register_write: bool) -> (Arc<ToolRegistry>, Arc<AtomicUsize>) {
    let registry = Arc::new(ToolRegistry::new());
    let concurrent = Arc::new(AtomicUsize::new(0));
    let max_concurrent = Arc::new(AtomicUsize::new(0));
    registry.register(Arc::new(ObservedDelayTool {
        name: "Read",
        concurrent: concurrent.clone(),
        max_concurrent: max_concurrent.clone(),
    }));
    if register_write {
        registry.register(Arc::new(ObservedDelayTool {
            name: "Write",
            concurrent,
            max_concurrent: max_concurrent.clone(),
        }));
    }
    (registry, max_concurrent)
}

#[tokio::test]
async fn test_parallel_tool_executor_preserves_input_order() {
    let (registry, max_concurrent) = delay_registry(false);
    let calls = vec![
        tool_call(
            "call_1",
            "Read",
            json!({ "label": "first", "delay_ms": 50 }),
        ),
        tool_call(
            "call_2",
            "Read",
            json!({ "label": "second", "delay_ms": 1 }),
        ),
    ];
    let outputs = ToolExecutionMode::Parallel
        .execute(&test_execution_context(), registry, &calls, None)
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
    let (registry, max_concurrent) = delay_registry(true);
    let calls = vec![
        tool_call("call_1", "Read", json!({ "label": "read", "delay_ms": 50 })),
        tool_call(
            "call_2",
            "Write",
            json!({ "label": "write", "delay_ms": 50 }),
        ),
    ];
    let outputs = ToolExecutionMode::Parallel
        .execute(&test_execution_context(), registry, &calls, None)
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
    let mut scheduler = StreamingToolScheduler::new(
        ToolExecutionMode::Sequential,
        1,
        test_execution_context(),
        registry,
        Some(stream_tx),
    );
    scheduler
        .push_call(
            ToolStreamKey { round: 0, index: 0 },
            tool_call(
                "call_progress",
                "Bash",
                json!({ "command": "printf 'hello from progress\\n'" }),
            ),
        )
        .await
        .expect("tool should schedule");
    let completed = scheduler
        .next_completed()
        .await
        .expect("finish")
        .expect("complete");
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
    let (registry, max_concurrent) = delay_registry(false);
    let (stream_tx, mut stream_rx) = mpsc::channel(32);
    let mut scheduler = StreamingToolScheduler::new(
        ToolExecutionMode::Parallel,
        2,
        test_execution_context(),
        registry,
        Some(stream_tx),
    );
    for index in 0..4 {
        scheduler
            .push_call(
                ToolStreamKey { round: 0, index },
                tool_call(
                    &format!("call_{index}"),
                    "Read",
                    json!({ "label": format!("read-{index}"), "delay_ms": 25 }),
                ),
            )
            .await
            .expect("tool should schedule");
    }
    let mut completed_count = 0;
    while scheduler.next_completed().await.expect("finish").is_some() {
        completed_count += 1;
    }
    assert_eq!(completed_count, 4);
    assert_eq!(max_concurrent.load(Ordering::SeqCst), 2);
    let mut wait_notices = Vec::new();
    while let Ok(event) = stream_rx.try_recv() {
        if let AgentKernelEventPayload::ToolProgressDelta(data) = event.payload {
            if data.progress_kind == ToolProgressKind::Status {
                wait_notices.push((data.call_id, data.message));
            }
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
    use talos_tools::CheckoutSnapshot;
    struct Checkout(std::sync::RwLock<CheckoutSnapshot>);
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
    let (workspace, original, linked) = (
        root.join("workspace"),
        root.join("original"),
        root.join("linked"),
    );
    for path in [&workspace, &original, &linked] {
        std::fs::create_dir(path).unwrap();
    }
    let mut execution = test_execution_context();
    execution.kernel_config = Arc::new(AgentKernelConfig {
        workspace_dir: workspace.to_string_lossy().into_owned(),
        ..Default::default()
    });
    execution.project_root = Some(original.clone());
    let checkout = Arc::new(Checkout(std::sync::RwLock::new(CheckoutSnapshot {
        path: original.clone(),
        verified: true,
    })));
    let registry = ToolRegistry::new();
    registry.set_worktree_control(checkout.clone());
    let before = build_tool_context(&execution, &registry, "before", None)
        .await
        .unwrap();
    assert_eq!(before.project_root(), Some(original.clone()));
    std::fs::remove_dir(&original).unwrap();
    execution.project_root = Some(linked.clone());
    let stale = build_tool_context(&execution, &registry, "stale", None)
        .await
        .unwrap();
    assert!(stale.project_root().is_none());
    assert_eq!(stale.unavailable_checkout(), Some(original.as_path()));
    let roots = &stale.sandbox_environment().unwrap().workspace_roots;
    assert_eq!(roots.len(), 1);
    assert_eq!(roots[0].as_path(), workspace);
    std::fs::create_dir(&original).unwrap();
    std::fs::write(original.join("marker"), "replacement").unwrap();
    checkout.0.write().unwrap().verified = false;
    let replaced = build_tool_context(&execution, &registry, "replaced", None)
        .await
        .unwrap();
    assert!(replaced.project_root().is_none());
    let sandbox = replaced.sandbox_environment().unwrap();
    assert_eq!(sandbox.workspace_roots, *roots);
    assert!(sandbox
        .denied_roots
        .iter()
        .any(|root| root.as_path() == original));
    talos_tools::register_core_local_tools(&registry);
    let read = registry
        .build_function_invocation("read", "Read", serde_json::json!({"path":"marker"}))
        .unwrap();
    let result = registry
        .execute_invocation_with_context(read, replaced)
        .await;
    assert!(result.is_err(), "{result:?}");
    #[cfg(unix)]
    {
        std::fs::remove_dir_all(&original).unwrap();
        std::fs::write(linked.join("marker"), "another checkout").unwrap();
        std::os::unix::fs::symlink(&linked, &original).unwrap();
        let alias = root.join("alias");
        std::os::unix::fs::symlink(&root, &alias).unwrap();
        for path in [
            alias.join("original/marker"),
            PathBuf::from("marker"),
            original.join("marker"),
            workspace.join("../original/marker"),
        ] {
            let ctx = build_tool_context(&execution, &registry, "symlink", None)
                .await
                .unwrap();
            let read = registry
                .build_function_invocation("read", "Read", serde_json::json!({"path":path}))
                .unwrap();
            let result = registry.execute_invocation_with_context(read, ctx).await;
            assert!(
                result.is_err(),
                "read through replaced checkout: {result:?}"
            );
        }
        let ctx = build_tool_context(&execution, &registry, "independent", None)
            .await
            .unwrap();
        for suffix in ["original/", "original/."] {
            let path = alias.join(suffix);
            assert!(talos_tools::runtimes::fs_read::resolve_tool_path(
                path.to_str().unwrap(),
                &ctx
            )
            .is_err());
        }
        let read = registry
            .build_function_invocation(
                "independent",
                "Read",
                serde_json::json!({"path":linked.join("marker")}),
            )
            .unwrap();
        registry
            .execute_invocation_with_context(read, ctx)
            .await
            .unwrap();
    }
    *checkout.0.write().unwrap() = CheckoutSnapshot {
        path: linked.clone(),
        verified: true,
    };
    let after = build_tool_context(&execution, &registry, "after", None)
        .await
        .unwrap();
    assert_eq!(after.project_root(), Some(linked.clone()));
    let roots = &after.sandbox_environment().unwrap().workspace_roots;
    assert!(roots.iter().any(|path| path.as_path() == linked));
    assert!(!roots.iter().any(|path| path.as_path() == original));
    std::fs::remove_dir_all(root).unwrap();
}

#[tokio::test]
async fn approved_bash_waits_for_the_active_reader_and_executes_once() {
    struct ReadGate(Arc<Notify>);
    #[async_trait]
    impl Tool for ReadGate {
        fn name(&self) -> &str {
            "echo_test"
        }
        fn description(&self) -> &str {
            "Read until the approval arrives"
        }
        fn behavior_flags(&self) -> ToolBehaviorFlags {
            ToolBehaviorFlags::read_only_parallel()
        }
        async fn execute_payload(
            &self,
            _: Value,
            _: ToolContext,
        ) -> TalosResult<ToolOutputPayload> {
            self.0.notified().await;
            Ok(ToolOutputPayload::success_text("done"))
        }
    }
    let release = Arc::new(Notify::new());
    let registry = Arc::new(ToolRegistry::new_with_sandbox(
        talos_tools_sandbox::test_sandbox(),
    ));
    register_core_local_tools(&registry);
    registry.register(Arc::new(ReadGate(release.clone())));
    let mut context = test_execution_context();
    let config = Arc::make_mut(&mut context.kernel_config);
    config.tool_parallelism = 2;
    config.tools.sandbox_policy.default_mode = talos_config::ToolSandboxModeConfig::WorkspaceWrite;
    config.tools.sandbox_policy.user_permission_mode =
        talos_config::ToolUserPermissionModeConfig::AskForApproval;
    let workspace = Path::new(&config.workspace_dir).canonicalize().unwrap();
    let marker = workspace.join("approved");
    let mode = crate::KernelExecutionSettings::try_from(&*config)
        .unwrap()
        .tool_execution_mode;
    let (tx, mut rx) = mpsc::channel(16);
    let mut scheduler =
        StreamingToolScheduler::new(mode, config.tool_parallelism, context, registry, Some(tx));
    let calls = [
        tool_call("read", "echo_test", json!({})),
        tool_call(
            "write",
            "Bash",
            json!({"command": format!("printf x >> '{}'", marker.display())}),
        ),
    ];
    for (index, call) in calls.into_iter().enumerate() {
        scheduler
            .push_call(ToolStreamKey { round: 0, index }, call)
            .await
            .unwrap();
    }
    let active = scheduler.active.clone();
    let respond = async {
        while let Some(event) = rx.recv().await {
            if let AgentKernelEventPayload::UserActionRequest(action) = event.payload {
                assert_eq!(action.call_id, "write");
                assert!(action.sandbox_request_fingerprint.is_some());
                action
                    .reply
                    .unwrap()
                    .send(UserActionResponse::SandboxApproval(
                        talos_types::SandboxApprovalDecision::AllowOnce,
                    ))
                    .await
                    .unwrap();
                // Cross the live reply handoff first. Tokio grants this read
                // after the pending action drops its queued write request.
                drop(active.read().await);
                while active.try_read().is_ok() {
                    tokio::task::yield_now().await;
                }
                assert!(!marker.exists());
                release.notify_one();
                return;
            }
        }
        panic!("expected live approval");
    };
    let run = async {
        for id in ["read", "write"] {
            let done = scheduler.next_completed().await.unwrap().unwrap();
            assert_eq!(done.output.call_id, id);
            assert!(!done.output.is_error, "{:?}", done.output);
        }
    };
    tokio::time::timeout(Duration::from_secs(10), async {
        tokio::join!(run, respond)
    })
    .await
    .unwrap();
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "x");
}
