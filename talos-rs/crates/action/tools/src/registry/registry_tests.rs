use super::*;
use crate::handlers::dynamic::DynamicToolFn;
use crate::output::ToolOutputPayload;
use crate::register_core_local_tools;
use crate::spec::{
    default_governance_for_source, RegisteredToolSpec, ToolParallelism, ToolPayloadKind, ToolSource,
};
use crate::trait_impl::EchoTestTool;
use crate::{
    AbsolutePathBuf, MemoryGetTool, MemorySearchTool, TalosToolErrorKind, ToolDispatchFailure,
    ToolPending, ToolSandboxEnvironment, ToolSearchTool,
};
use async_trait::async_trait;
use serde_json::json;
use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::Arc;
use talos_config::{AgentKernelConfig, ToolSandboxModeConfig};
use talos_error::TalosError;
use talos_llm_provider::ToolDefinition;
use talos_tools_policy::ToolPolicy;
use talos_types::{
    SandboxApprovalDecision, SandboxApprovalPresentation, SandboxFileOperation, UserActionResponse,
};

struct LargeErrorTool;
struct GateTool {
    name: &'static str,
    fail_validation: bool,
    executes: Arc<AtomicUsize>,
}
struct FakeMcpHandler;

#[async_trait]
impl Tool for LargeErrorTool {
    fn name(&self) -> &str {
        "large_error"
    }
    fn description(&self) -> &str {
        "Returns a large error string for testing"
    }
    async fn execute_payload(&self, _: Value, _: ToolContext) -> TalosResult<ToolOutputPayload> {
        Ok(ToolOutputPayload::failure_structured(
            String::new(),
            Some(json!({ "error": "e".repeat(256) })),
        ))
    }
}

#[async_trait]
impl Tool for GateTool {
    fn name(&self) -> &str {
        self.name
    }
    fn description(&self) -> &str {
        if self.fail_validation {
            "Fails validation before execute"
        } else {
            "Fails semantic permission before execute"
        }
    }
    fn validate_input(&self, _: &Value) -> TalosResult<()> {
        if self.fail_validation {
            Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "validation gate rejected input".to_string(),
            ))
        } else {
            Ok(())
        }
    }
    fn check_permissions(&self, _: &Value, _: &ToolContext) -> TalosResult<()> {
        if self.fail_validation {
            Ok(())
        } else {
            Err(TalosError::authorization_denied())
        }
    }
    async fn execute_payload(&self, _: Value, _: ToolContext) -> TalosResult<ToolOutputPayload> {
        self.executes.fetch_add(1, Ordering::SeqCst);
        Ok(ToolOutputPayload::success_text("should not run"))
    }
}

#[async_trait]
impl ToolHandler for FakeMcpHandler {
    fn kind(&self) -> ToolSource {
        ToolSource::Mcp
    }
    fn matches(&self, _: &ToolInvocation) -> bool {
        true
    }
    async fn handle(
        &self,
        _: ToolInvocation,
        _: ToolDispatchContext,
    ) -> TalosResult<ToolDispatchOutcome> {
        Ok(ToolDispatchOutcome::executed(
            ToolOutputPayload::success_text("mcp ok"),
        ))
    }
}

fn assert_tool_failure(
    failure: ToolDispatchFailure,
    expected_kind: TalosToolErrorKind,
    expected_gate_source: &str,
    expected_fragment: &str,
) {
    let message = failure.error().diagnostic_message();
    assert!(
        message.contains(expected_fragment),
        "missing expected fragment '{expected_fragment}': {message}"
    );
    let error = failure
        .into_outcome()
        .envelope()
        .error
        .expect("expected structured tool failure");
    assert_eq!(error.error_kind, expected_kind);
    assert_eq!(error.gate_source.as_deref(), Some(expected_gate_source));
}

fn kernel_config(
    default_mode: ToolSandboxModeConfig,
    user_permission_mode: talos_config::ToolUserPermissionModeConfig,
) -> Arc<AgentKernelConfig> {
    let mut config = AgentKernelConfig::default();
    config.tools.sandbox_policy.default_mode = default_mode;
    config.tools.sandbox_policy.user_permission_mode = user_permission_mode;
    Arc::new(config)
}

fn full_access_kernel_config() -> Arc<AgentKernelConfig> {
    kernel_config(
        ToolSandboxModeConfig::DangerFullAccess,
        talos_config::ToolUserPermissionModeConfig::default(),
    )
}

fn workspace_write_kernel_config() -> Arc<AgentKernelConfig> {
    kernel_config(
        ToolSandboxModeConfig::WorkspaceWrite,
        talos_config::ToolUserPermissionModeConfig::AskForApproval,
    )
}

fn local_tool_context(
    session_id: &str,
    user_id: &str,
    config: Arc<AgentKernelConfig>,
    root: &Path,
) -> ToolContext {
    let root = AbsolutePathBuf::new(
        root.canonicalize()
            .expect("sandbox root should canonicalize"),
    )
    .expect("sandbox root should be absolute");
    let project_root = root.as_path().to_path_buf();
    let mut config = (*config).clone();
    config.workspace_dir = project_root.to_string_lossy().into_owned();
    let environment =
        ToolSandboxEnvironment::local(vec![root], Vec::new()).expect("valid sandbox env");
    ToolContext::new_with_kernel_config(session_id, user_id, Some(Arc::new(config)))
        .with_turn_id("test-turn")
        .with_project_root(project_root)
        .with_sandbox_environment(environment)
}

fn allow_list_core_registry(allow: &[&str]) -> ToolRegistry {
    let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(allow.to_vec()));
    register_core_local_tools(&registry);
    registry
}

async fn invoke(
    registry: &ToolRegistry,
    context: ToolContext,
    call_id: &str,
    tool_name: &str,
    args: Value,
) -> ToolDispatchResult<ToolDispatchOutcome> {
    let invocation = registry
        .build_function_invocation(call_id, tool_name, args)
        .expect("invocation should build");
    registry
        .execute_invocation_with_context(invocation, context)
        .await
}

fn expect_sandbox_approval(
    outcome: ToolDispatchOutcome,
) -> (talos_types::SandboxApprovalParams, String) {
    let ToolDispatchOutcome::Pending {
        pending:
            ToolPending::SandboxApproval {
                params,
                request_fingerprint,
            },
        ..
    } = outcome
    else {
        panic!("expected SandboxApproval pending outcome, got {outcome:?}");
    };
    (params, request_fingerprint)
}

fn reply_sandbox_approval(
    context: &ToolContext,
    call_id: &str,
    fingerprint: String,
    decision: SandboxApprovalDecision,
) {
    context.set_sandbox_approval_fingerprint(call_id, fingerprint);
    context.set_user_action_response(call_id, UserActionResponse::SandboxApproval(decision));
}

fn register_fake_mcp(registry: &ToolRegistry, tool_name: &str) {
    let spec = RegisteredToolSpec::new(
        ToolDefinition::new(
            tool_name,
            "MCP browser navigation",
            Some(json!({ "type": "object" })),
        ),
        ToolSource::Mcp,
        ToolPayloadKind::Mcp,
        ToolParallelism::ParallelSafe,
        false,
        default_governance_for_source(ToolSource::Mcp),
    );
    registry.register_handler(tool_name, spec, Arc::new(FakeMcpHandler));
}

async fn assert_echo_executes(
    registry: &ToolRegistry,
    context: ToolContext,
    call_id: &str,
    args: Value,
    expected_content: &str,
) {
    let result = invoke(registry, context, call_id, "echo_test", args)
        .await
        .expect("echo invocation should succeed");
    assert!(!result.is_error());
    assert_eq!(result.content(), expected_content);
}

#[tokio::test]
async fn test_registry_register_and_execute() {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTestTool));
    assert_echo_executes(
        &registry,
        ToolContext::default(),
        "call-register",
        json!("hello"),
        "hello",
    )
    .await;
}

#[tokio::test]
async fn test_registry_tool_not_found() {
    let registry = ToolRegistry::new();
    assert!(registry
        .build_function_invocation("call-missing", "nonexistent_tool", json!("test"))
        .is_err());
}

#[tokio::test]
async fn test_registry_allow_list_and_validation_failures() {
    enum RegisteredTools {
        Echo,
        Validation,
        Permission,
        Core,
    }
    struct FailureCase {
        name: &'static str,
        allow: &'static [&'static str],
        tools: RegisteredTools,
        tool_name: &'static str,
        args: Value,
        expected_kind: TalosToolErrorKind,
        expected_gate: &'static str,
        expected_fragment: &'static str,
    }
    let cases = [
        FailureCase {
            name: "policy_enforcement",
            allow: &["read"],
            tools: RegisteredTools::Echo,
            tool_name: "echo_test",
            args: json!("hello"),
            expected_kind: TalosToolErrorKind::PermissionRejection,
            expected_gate: GATE_SOURCE_ALLOW_LIST,
            expected_fragment: "authorization denied",
        },
        FailureCase {
            name: "validation_gate",
            allow: &["validation_gate"],
            tools: RegisteredTools::Validation,
            tool_name: "validation_gate",
            args: json!({"path": "demo.txt"}),
            expected_kind: TalosToolErrorKind::ValidationFailure,
            expected_gate: GATE_SOURCE_TOOL_SEMANTIC,
            expected_fragment: "validation gate rejected input",
        },
        FailureCase {
            name: "permission_gate",
            allow: &["permission_gate"],
            tools: RegisteredTools::Permission,
            tool_name: "permission_gate",
            args: json!({"path": "demo.txt"}),
            expected_kind: TalosToolErrorKind::PermissionRejection,
            expected_gate: GATE_SOURCE_TOOL_SEMANTIC,
            expected_fragment: "authorization denied",
        },
        FailureCase {
            name: "read_validation",
            allow: &["Read"],
            tools: RegisteredTools::Core,
            tool_name: "Read",
            args: json!({}),
            expected_kind: TalosToolErrorKind::ValidationFailure,
            expected_gate: GATE_SOURCE_TOOL_SEMANTIC,
            expected_fragment: "path is required",
        },
        FailureCase {
            name: "edit_validation",
            allow: &["Edit"],
            tools: RegisteredTools::Core,
            tool_name: "Edit",
            args: json!({"path": "demo.txt"}),
            expected_kind: TalosToolErrorKind::ValidationFailure,
            expected_gate: GATE_SOURCE_TOOL_SEMANTIC,
            expected_fragment: "find/old_string is required",
        },
    ];
    for case in cases {
        let executes = Arc::new(AtomicUsize::new(0));
        let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(case.allow.to_vec()));
        match case.tools {
            RegisteredTools::Echo => registry.register(Arc::new(EchoTestTool)),
            RegisteredTools::Validation => registry.register(Arc::new(GateTool {
                name: "validation_gate",
                fail_validation: true,
                executes: executes.clone(),
            })),
            RegisteredTools::Permission => registry.register(Arc::new(GateTool {
                name: "permission_gate",
                fail_validation: false,
                executes: executes.clone(),
            })),
            RegisteredTools::Core => register_core_local_tools(&registry),
        }
        let err = invoke(
            &registry,
            ToolContext::default(),
            &format!("call-{}", case.name),
            case.tool_name,
            case.args,
        )
        .await
        .expect_err(&format!("case = {}: expected failure", case.name));
        assert_tool_failure(
            err,
            case.expected_kind,
            case.expected_gate,
            case.expected_fragment,
        );
        assert_eq!(executes.load(Ordering::SeqCst), 0, "case = {}", case.name);
    }
}

#[tokio::test]
async fn test_registry_policy_allowed_tool() {
    let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(vec!["echo_test"]));
    registry.register(Arc::new(EchoTestTool));
    assert_echo_executes(
        &registry,
        ToolContext::default(),
        "call-allowed",
        json!("hello"),
        "hello",
    )
    .await;
}

#[tokio::test]
async fn test_mcp_tools_bypass_static_allow_list() {
    let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(vec!["Read"]));
    let tool_name = "mcp__playwright__browser_navigate";
    register_fake_mcp(&registry, tool_name);

    assert!(registry
        .list_allowed_tool_names()
        .contains(&tool_name.to_string()));
    assert!(registry.is_tool_available(tool_name));

    let result = invoke(
        &registry,
        ToolContext::default(),
        "call-mcp",
        tool_name,
        json!({ "url": "https://news.ycombinator.com/news" }),
    )
    .await
    .expect("MCP source tools should bypass static allow-list");
    assert_eq!(result.content(), "mcp ok");
}

#[tokio::test]
async fn test_list_allowed_tools() {
    let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(vec!["read", "write"]));
    registry.register(Arc::new(EchoTestTool));
    assert!(!registry
        .list_allowed_tool_names()
        .contains(&"echo_test".to_string()));
}

#[tokio::test]
async fn test_is_tool_available() {
    for (allow, expected) in [(&["read"][..], false), (&["echo_test"][..], true)] {
        let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(allow.to_vec()));
        registry.register(Arc::new(EchoTestTool));
        assert_eq!(registry.is_tool_available("echo_test"), expected);
    }
}

#[tokio::test]
async fn test_registry_execute_invocation_with_context() {
    let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(vec!["echo_test"]));
    registry.register(Arc::new(EchoTestTool));
    assert_echo_executes(
        &registry,
        ToolContext::new("session-ctx", "user-ctx"),
        "call-ctx",
        json!("hello"),
        "hello",
    )
    .await;
}

#[tokio::test]
async fn sandbox_approval_allow_once_replays_the_same_bash_invocation_once() {
    let workspace = tempfile::tempdir().expect("temp dir should create");
    let workspace_path = std::fs::canonicalize(workspace.path()).expect("workspace should resolve");
    let marker = workspace_path.join("approval-marker");
    let mut paths = talos_tools_sandbox::SandboxRuntimePaths::default();
    if cfg!(target_os = "linux") {
        let helper = std::env::var_os("TALOS_LINUX_SANDBOX_HELPER")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| {
                let exe = std::env::current_exe().expect("test executable must resolve");
                let dir = exe.parent().expect("test artifact directory");
                let runtime_dir = if dir.file_name() == Some(std::ffi::OsStr::new("deps")) {
                    dir.parent().expect("Cargo runtime directory")
                } else {
                    dir
                };
                runtime_dir.join("talos-linux-sandbox-launcher")
            });
        assert!(
            helper.is_file(),
            "Supply TALOS_LINUX_SANDBOX_HELPER or run just test to build the Linux helper"
        );
        paths.linux_helper_executable = Some(helper);
    }
    let registry = ToolRegistry::new_with_policy_and_sandbox(
        ToolPolicy::allow_list(vec!["Bash"]),
        ToolSandbox::with_runtime_paths(paths),
    );
    register_core_local_tools(&registry);
    let invocation = registry
        .build_function_invocation(
            "call-bash-approval",
            "Bash",
            json!({ "command": format!("printf x >> '{}'", marker.display()) }),
        )
        .expect("Bash invocation should build");
    let context = local_tool_context(
        "session-bash-approval",
        "user-bash-approval",
        workspace_write_kernel_config(),
        &workspace_path,
    );

    let pending = registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .expect("approval should become pending");
    let (params, request_fingerprint) = expect_sandbox_approval(pending);
    assert_eq!(
        params.available_decisions,
        vec![
            SandboxApprovalDecision::AllowOnce,
            SandboxApprovalDecision::Deny,
            SandboxApprovalDecision::Cancel,
        ]
    );
    assert!(!marker.exists());

    reply_sandbox_approval(
        &context,
        "call-bash-approval",
        request_fingerprint,
        SandboxApprovalDecision::AllowOnce,
    );
    let outcome = registry
        .execute_invocation_with_context(invocation, context)
        .await
        .expect("matching one-time approval should execute");
    let ToolDispatchOutcome::Executed { payload } = outcome else {
        panic!("approved Bash invocation should execute");
    };
    assert!(
        matches!(&payload, ToolOutputPayload::Function { success: true, .. }),
        "approved Bash invocation failed: {payload:?}"
    );
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "x");
}

#[tokio::test]
async fn sandbox_approval_rejects_a_changed_scope_without_side_effect() {
    let workspace = tempfile::tempdir().expect("temp dir should create");
    let marker = workspace.path().join("must-not-exist");
    let registry = allow_list_core_registry(&["Bash"]);
    let context = local_tool_context(
        "session-bash-scope",
        "user-bash-scope",
        workspace_write_kernel_config(),
        workspace.path(),
    );
    reply_sandbox_approval(
        &context,
        "call-bash-scope",
        "sar_wrong_scope".to_string(),
        SandboxApprovalDecision::AllowOnce,
    );
    let error = invoke(
        &registry,
        context,
        "call-bash-scope",
        "Bash",
        json!({
            "command": format!("touch '{}'", marker.display()),
            "dangerously_disable_sandbox": true
        }),
    )
    .await
    .expect_err("changed approval scope should fail closed");
    assert_tool_failure(
        error,
        TalosToolErrorKind::PermissionRejection,
        "sandbox_policy",
        "scope does not match",
    );
    assert!(!marker.exists());
}

#[tokio::test]
async fn sandbox_approval_deny_returns_a_tool_failure_without_execution() {
    let workspace = tempfile::tempdir().expect("temp dir should create");
    let marker = workspace.path().join("must-not-exist");
    let registry = allow_list_core_registry(&["Bash"]);
    let context = local_tool_context(
        "session-bash-deny",
        "user-bash-deny",
        workspace_write_kernel_config(),
        workspace.path(),
    );
    context.set_user_action_response(
        "call-bash-deny",
        UserActionResponse::SandboxApproval(SandboxApprovalDecision::Deny),
    );
    let outcome = invoke(
        &registry,
        context,
        "call-bash-deny",
        "Bash",
        json!({
            "command": format!("touch '{}'", marker.display()),
            "dangerously_disable_sandbox": true
        }),
    )
    .await
    .expect("denial should be returned to the model as a tool result");
    assert!(matches!(
        outcome,
        ToolDispatchOutcome::Executed {
            payload: ToolOutputPayload::Function { success: false, .. }
        }
    ));
    assert!(!marker.exists());
}

#[tokio::test]
async fn test_registry_binds_full_access_permit_for_bash() {
    let workspace = tempfile::tempdir().expect("temp dir should create");
    let registry = allow_list_core_registry(&["Bash"]);
    let context = local_tool_context(
        "session-bash-sandbox",
        "user-bash-sandbox",
        full_access_kernel_config(),
        workspace.path(),
    );
    let outcome = invoke(
        &registry,
        context,
        "call-bash-sandbox-permit",
        "Bash",
        json!({"command": "printf sandbox-permit-bound"}),
    )
    .await
    .expect("Bash should execute through the bound permit");
    assert!(outcome.content().contains("sandbox-permit-bound"));
}

#[cfg(unix)]
#[tokio::test]
async fn worker_path_dispatches_grep_through_the_bound_permit() {
    use std::os::unix::fs::PermissionsExt;

    let workspace = tempfile::tempdir().expect("temp dir should create");
    let bin = tempfile::tempdir().expect("fixture bin should create");
    let bin_path = bin.path().canonicalize().unwrap();
    let rg = bin_path.join("rg");
    std::fs::write(
        &rg,
        r#"#!/bin/sh
[ "$PATH/rg" = "$0" ] || exit 2
printf '%s\n' '{"type":"match","data":{"path":{"text":"sample.txt"},"lines":{"text":"worker rg fixture"},"line_number":1,"submatches":[{"start":0}]}}'
"#,
    )
    .expect("rg fixture should write");
    std::fs::set_permissions(&rg, std::fs::Permissions::from_mode(0o755)).unwrap();
    let environment = WorkerToolEnvironment::assemble(&[bin_path], None, None);
    let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(vec!["Grep"]))
        .with_worker_environment(environment);
    register_core_local_tools(&registry);
    let context = local_tool_context(
        "session-grep-worker-path",
        "user-grep-worker-path",
        full_access_kernel_config(),
        workspace.path(),
    );
    let outcome = invoke(
        &registry,
        context,
        "call-grep-worker-path",
        "Grep",
        json!({"pattern": "worker rg fixture", "path": ".", "output_mode": "content"}),
    )
    .await
    .expect("Grep should execute through the bound permit");
    assert!(outcome.content().contains("worker rg fixture"));
}

#[tokio::test]
async fn missing_worker_rg_reports_an_actionable_dependency_error() {
    let native = WorkerToolEnvironment::assemble(&[], None, None);
    for (environment, expected, unexpected) in [
        (
            native.clone(),
            "Install ripgrep",
            "rebuild or replace the image",
        ),
        (
            native.with_packaged_ripgrep(),
            "rebuild or replace the image",
            "Install ripgrep",
        ),
    ] {
        let workspace = tempfile::tempdir().unwrap();
        let registry = ToolRegistry::new().with_worker_environment(environment);
        registry.register(Arc::new(crate::GrepTool));
        let context = local_tool_context(
            "missing-rg",
            "user-missing-rg",
            full_access_kernel_config(),
            workspace.path(),
        );
        let failure = invoke(
            &registry,
            context,
            "missing-rg",
            "Grep",
            json!({"pattern": "unused", "path": "."}),
        )
        .await
        .expect_err("Grep should require rg from the Worker PATH");
        assert_eq!(
            failure.error().error_code(),
            talos_error::ErrorCode::ResourceNotFound
        );
        let message = failure.error().to_api_error().message;
        assert!(message.contains(expected));
        assert!(!message.contains(unexpected));
        assert!(message.contains("tools.environment.path_prepend"));
    }
}

#[tokio::test]
async fn test_registry_binds_workspace_write_permit_for_file_tool() {
    let workspace = tempfile::tempdir().expect("temp dir should create");
    let target = workspace.path().join("nested/output.txt");
    let registry = allow_list_core_registry(&["Write"]);
    let context = local_tool_context(
        "session-write-sandbox",
        "user-write-sandbox",
        workspace_write_kernel_config(),
        workspace.path(),
    );
    invoke(
        &registry,
        context,
        "call-write-sandbox-permit",
        "Write",
        json!({"path": target, "content": "workspace write"}),
    )
    .await
    .expect("workspace Write should execute through the bound permit");
    assert_eq!(std::fs::read_to_string(target).unwrap(), "workspace write");
}

fn outside_workspace_setup(
    tool: &str,
    session: &str,
    user: &str,
) -> (
    tempfile::TempDir,
    std::path::PathBuf,
    ToolRegistry,
    ToolContext,
) {
    let parent = tempfile::tempdir().expect("temp dir should create");
    let workspace = parent.path().join("workspace");
    std::fs::create_dir(&workspace).expect("workspace should create");
    let registry = allow_list_core_registry(&[tool]);
    let context = local_tool_context(session, user, workspace_write_kernel_config(), &workspace);
    (parent, workspace, registry, context)
}

#[tokio::test]
async fn test_registry_approves_file_write_outside_workspace_before_side_effect() {
    let (parent, _workspace, registry, context) =
        outside_workspace_setup("Write", "session-write-denied", "user-write-denied");
    let marker = parent.path().join("must-not-exist");
    let invocation = registry
        .build_function_invocation(
            "call-write-outside-workspace",
            "Write",
            json!({"path": marker, "content": "denied"}),
        )
        .expect("Write invocation should build");

    let pending = registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .expect("outside write should request approval");
    let (params, request_fingerprint) = expect_sandbox_approval(pending);
    assert_eq!(
        params.presentation,
        SandboxApprovalPresentation::FileSystem {
            operation: SandboxFileOperation::Write,
            paths: vec![std::fs::canonicalize(parent.path())
                .unwrap()
                .display()
                .to_string()],
        }
    );
    assert!(!marker.exists());

    reply_sandbox_approval(
        &context,
        "call-write-outside-workspace",
        request_fingerprint.clone(),
        SandboxApprovalDecision::Cancel,
    );
    let cancelled = registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .expect_err("cancelled outside write should stop execution");
    assert!(cancelled
        .error()
        .to_string()
        .contains("approval was cancelled"));
    assert!(!marker.exists());

    reply_sandbox_approval(
        &context,
        "call-write-outside-workspace",
        request_fingerprint.clone(),
        SandboxApprovalDecision::Deny,
    );
    let denied = registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .expect("denied outside write should return a tool result");
    assert!(matches!(denied, ToolDispatchOutcome::Executed { .. }));
    assert!(!marker.exists());

    reply_sandbox_approval(
        &context,
        "call-write-outside-workspace",
        request_fingerprint,
        SandboxApprovalDecision::AllowOnce,
    );
    registry
        .execute_invocation_with_context(invocation, context)
        .await
        .expect("approved outside write should execute");
    assert_eq!(std::fs::read_to_string(marker).unwrap(), "denied");
}

#[tokio::test]
async fn test_registry_requests_scoped_approval_for_file_read_outside_workspace() {
    let (parent, _workspace, registry, context) =
        outside_workspace_setup("Read", "session-read-denied", "user-read-denied");
    let outside = parent.path().join("outside.txt");
    std::fs::write(&outside, "outside").expect("fixture should write");
    let invocation = registry
        .build_function_invocation(
            "call-read-outside-workspace",
            "Read",
            json!({"path": outside}),
        )
        .expect("Read invocation should build");

    let outcome = registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .expect("outside read should request approval");
    let (params, request_fingerprint) = expect_sandbox_approval(outcome);
    assert_eq!(
        params.presentation,
        SandboxApprovalPresentation::FileSystem {
            operation: SandboxFileOperation::Read,
            paths: vec![std::fs::canonicalize(outside)
                .unwrap()
                .display()
                .to_string()],
        }
    );

    reply_sandbox_approval(
        &context,
        "call-read-outside-workspace",
        request_fingerprint,
        SandboxApprovalDecision::AllowOnce,
    );
    let approved = registry
        .execute_invocation_with_context(invocation, context)
        .await
        .expect("approved outside read should execute");
    assert!(matches!(approved, ToolDispatchOutcome::Executed { .. }));
}

#[tokio::test]
async fn test_outer_allow_list_rejects_before_tool_dispatch() {
    let registry = allow_list_core_registry(&["Read"]);
    let err = invoke(
        &registry,
        ToolContext::default(),
        "call-bash-allow-list",
        "Bash",
        json!({"command": "echo hi"}),
    )
    .await
    .unwrap_err();
    assert_tool_failure(
        err,
        TalosToolErrorKind::PermissionRejection,
        GATE_SOURCE_ALLOW_LIST,
        "authorization denied",
    );
}

#[tokio::test]
async fn test_default_registry_allows_memory_search() {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(MemorySearchTool));
    let workspace = tempfile::tempdir().expect("temp dir should create");
    tokio::fs::write(workspace.path().join("MEMORY.md"), "Search target memory\n")
        .await
        .expect("root memory should write");
    let config = AgentKernelConfig {
        workspace_dir: workspace.path().to_string_lossy().to_string(),
        ..Default::default()
    };
    let context =
        ToolContext::new_with_kernel_config("session-ctx", "user-ctx", Some(Arc::new(config)));
    let error = invoke(
        &registry,
        context,
        "call-memory",
        "MemorySearch",
        json!({ "query": "target" }),
    )
    .await
    .expect_err("MemorySearch should fail without injected memory store");
    assert!(error
        .error()
        .is_code(talos_error::ErrorCode::ToolExecutionFailed));
}

#[test]
fn test_get_tool_definitions() {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTestTool));
    let defs = registry.get_tool_definitions();
    assert_eq!(defs.len(), 1);
    assert_eq!(defs[0].name, "echo_test");
}

#[test]
fn test_get_tool_definitions_uses_stable_priority_order() {
    use crate::{BashTool, GlobTool, GrepTool, ReadTool};

    let registry = ToolRegistry::new();
    for tool in [
        Arc::new(GlobTool) as Arc<dyn Tool>,
        Arc::new(BashTool),
        Arc::new(ReadTool),
        Arc::new(GrepTool),
    ] {
        registry.register(tool);
    }
    let names: Vec<_> = registry
        .get_tool_definitions()
        .iter()
        .map(|def| def.name.clone())
        .collect();
    assert_eq!(names, ["Grep", "Read", "Glob", "Bash"]);
}

#[test]
fn test_tool_catalog_tracks_parallel_metadata() {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(MemorySearchTool));
    assert!(registry.tool_supports_parallel("MemorySearch", &[]));
    assert!(!registry.tool_supports_parallel("exec", &[]));
}

#[test]
fn core_local_tools_declare_explicit_sandbox_operations() {
    use talos_tools_sandbox::ToolSandboxOperationKind::{FileSystem, SpawnProcess};

    let registry = ToolRegistry::new();
    register_core_local_tools(&registry);
    let catalog = registry.tool_catalog();

    for (name, operation) in [
        ("Bash", SpawnProcess),
        ("Grep", SpawnProcess),
        ("Read", FileSystem),
        ("Write", FileSystem),
        ("Edit", FileSystem),
        ("Glob", FileSystem),
    ] {
        assert_eq!(
            catalog
                .find(name)
                .expect("core tool registered")
                .sandbox_operation,
            Some(operation),
            "{name} must declare its sandbox operation"
        );
    }
}

#[test]
fn test_request_time_selection_activates_memory_tools_only_for_memory_requests() {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(MemorySearchTool));
    registry.register(Arc::new(MemoryGetTool));

    let names_for = |req: &ToolSelectionRequest| -> Vec<String> {
        registry
            .get_tool_definitions_for_request(req)
            .into_iter()
            .map(|d| d.name)
            .collect()
    };
    let default_names = names_for(&ToolSelectionRequest::default());
    assert!(!default_names.contains(&"MemorySearch".to_string()));
    assert!(!default_names.contains(&"MemoryGet".to_string()));

    let memory_names = names_for(
        &ToolSelectionRequest::default()
            .with_session_id("session-selection")
            .with_user_input("search memory for prior decisions"),
    );
    assert!(memory_names.contains(&"MemorySearch".to_string()));
    assert!(memory_names.contains(&"MemoryGet".to_string()));
}

#[tokio::test]
async fn test_deferred_tools_require_tool_search_activation() {
    for (name, session_id, tool_name, is_mcp, query) in [
        (
            "dynamic",
            "session-selection",
            "deferred_greet",
            false,
            "deferred_greet",
        ),
        (
            "mcp",
            "session-mcp-selection",
            "mcp__playwright__browser_navigate",
            true,
            "playwright",
        ),
    ] {
        let registry = ToolRegistry::new();
        registry.register(Arc::new(ToolSearchTool));
        if is_mcp {
            register_fake_mcp(&registry, tool_name);
        } else {
            registry.register_external_dynamic_tool(RegisteredToolSpec::new(
                ToolDefinition::new(tool_name, "Greet the user", None),
                ToolSource::Dynamic,
                ToolPayloadKind::Function,
                ToolParallelism::ParallelSafe,
                false,
                default_governance_for_source(ToolSource::Dynamic),
            ));
        }

        let request = ToolSelectionRequest::default().with_session_id(session_id);
        let names: Vec<_> = registry
            .get_tool_definitions_for_request(&request)
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert!(names.contains(&"ToolSearch".to_string()), "case = {name}");
        assert!(!names.contains(&tool_name.to_string()), "case = {name}");

        let context = registry.build_context(session_id, "user-1", None);
        invoke(
            &registry,
            context,
            "call-search",
            "ToolSearch",
            json!({ "query": query }),
        )
        .await
        .unwrap_or_else(|e| panic!("case = {name}: tool search activation failed: {e:?}"));

        let activated: Vec<_> = registry
            .get_tool_definitions_for_request(&request)
            .into_iter()
            .map(|d| d.name)
            .collect();
        assert!(activated.contains(&tool_name.to_string()), "case = {name}");
    }
}

#[test]
fn test_register_dynamic_tool_stays_in_catalog_but_not_default_model_context() {
    let registry = ToolRegistry::new();
    let spec = RegisteredToolSpec::new(
        ToolDefinition::new("dynamic_greet", "Greet the user", None),
        ToolSource::Dynamic,
        ToolPayloadKind::Function,
        ToolParallelism::ParallelSafe,
        false,
        default_governance_for_source(ToolSource::Dynamic),
    );
    let func: DynamicToolFn =
        Arc::new(|_, _| Box::pin(async move { Ok(ToolOutputPayload::success_text("Hello!")) }));
    registry.register_dynamic_tool(spec, func);

    assert!(!registry
        .get_tool_definitions()
        .iter()
        .any(|d| d.name == "dynamic_greet"));
    assert!(registry
        .list_tool_names()
        .contains(&"dynamic_greet".to_string()));
}

#[tokio::test]
async fn test_registry_dispatch_function_invocation() {
    let registry = ToolRegistry::new();
    registry.register(Arc::new(EchoTestTool));
    assert_echo_executes(
        &registry,
        ToolContext::new("session", "user"),
        "call-1",
        json!({"value": "hello"}),
        "{\"value\":\"hello\"}",
    )
    .await;
}

#[tokio::test]
async fn test_registry_truncates_large_output_and_error_with_context_limit() {
    for (name, limit, tool, args, expect_error) in [
        (
            "output_limit",
            64,
            "echo_test",
            json!("a".repeat(256)),
            false,
        ),
        ("error_limit", 80, "large_error", json!(null), true),
    ] {
        let registry = ToolRegistry::new_with_policy(ToolPolicy::allow_list(vec![tool]));
        registry.register(Arc::new(EchoTestTool));
        registry.register(Arc::new(LargeErrorTool));
        let context = ToolContext::new_with_kernel_config(
            "session",
            "user",
            Some(Arc::new(AgentKernelConfig {
                tool_result_max_bytes: limit,
                ..Default::default()
            })),
        );
        let outcome = invoke(&registry, context, &format!("call-{name}"), tool, args)
            .await
            .expect("execution should return truncated result");
        assert_eq!(outcome.is_error(), expect_error, "case = {name}");
        let text = if expect_error {
            outcome
                .payload()
                .and_then(ToolOutputPayload::error_message)
                .unwrap_or_default()
        } else {
            outcome.content().to_string()
        };
        assert!(text.len() <= limit, "case = {name}");
        assert!(text.contains("[truncated]"), "case = {name}");
    }
}
