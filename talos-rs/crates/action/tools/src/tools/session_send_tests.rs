use std::sync::{Arc, Mutex};

use super::*;
use crate::{
    register_core_local_tools, SessionControl, SessionSendFuture, ToolPending, ToolRegistry,
};
use serde_json::json;
use talos_config::{AgentKernelConfig, ToolSandboxModeConfig};
use talos_types::{SessionToolSendPolicy, SessionToolSendRequest, UserPermissionMode};

#[derive(Default)]
struct SendControl(Mutex<Vec<SessionToolSendRequest>>);

impl SessionControl for SendControl {
    fn list<'a>(&'a self, _: SessionToolListRequest) -> crate::SessionListFuture<'a> {
        Box::pin(async { panic!("send must not list Sessions") })
    }
    fn read<'a>(&'a self, _: SessionToolReadRequest) -> crate::SessionReadFuture<'a> {
        Box::pin(async { panic!("send must not read Sessions") })
    }
    fn send<'a>(&'a self, request: SessionToolSendRequest) -> SessionSendFuture<'a> {
        let approved = request
            .approval
            .as_ref()
            .is_some_and(|a| a.decision == SandboxApprovalDecision::AllowOnce);
        self.0.lock().unwrap().push(request);
        Box::pin(async move {
            if approved {
                return Ok(SessionToolSendResult::Sent(
                    talos_types::SessionSendResponse {
                        message_id: "accepted".into(),
                        turn: talos_types::AgentTurnRef::new("target", "running"),
                    },
                ));
            }
            Ok(SessionToolSendResult::RequiresConfirmation {
                request_fingerprint: "durable-worker-challenge".into(),
            })
        })
    }
}

#[test]
fn external_send_policy_covers_modes_and_fails_closed() {
    use SessionToolSendPolicy::{Allow, Deny, RequireConfirmation};
    assert_eq!(
        crate::orchestrator::session_send_policy(&ToolContext::new("s", "u")),
        Deny
    );
    for (mode, expected) in [
        (UserPermissionMode::AskForApproval, RequireConfirmation),
        (UserPermissionMode::ApproveForMe, Allow),
        (UserPermissionMode::FullAccess, Allow),
    ] {
        for (sandbox_mode, decision) in [
            (ToolSandboxModeConfig::UseDefault, expected),
            (ToolSandboxModeConfig::ReadOnly, Deny),
        ] {
            let mut config = AgentKernelConfig::default();
            config.tools.sandbox_policy.default_mode = sandbox_mode;
            let context = ToolContext::new_with_kernel_config("s", "u", Some(Arc::new(config)))
                .with_sandbox_user_permission_mode(mode);
            assert_eq!(crate::orchestrator::session_send_policy(&context), decision);
        }
    }
}

#[tokio::test]
async fn dispatch_suspends_with_exact_input_and_resumes_only_typed_approval() {
    let registry = ToolRegistry::new();
    register_core_local_tools(&registry);
    let control = Arc::new(SendControl::default());
    registry.set_session_control(control.clone());
    let input =
        json!({"action":"send", "sessionId":"target", "input":{"type":"text","text":"exact text"}});
    let invocation = registry
        .build_function_invocation("call-send", "session", input)
        .unwrap();
    let context = registry
        .build_context(
            "caller",
            "alice",
            Some(Arc::new(AgentKernelConfig::default())),
        )
        .with_turn_id("turn")
        .with_agent_id("agent")
        .with_sandbox_user_permission_mode(UserPermissionMode::AskForApproval);
    let outcome = registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .unwrap();
    let ToolDispatchOutcome::Pending {
        pending:
            ToolPending::SandboxApproval {
                params,
                request_fingerprint,
            },
        ..
    } = outcome
    else {
        panic!("send must suspend at the generic typed approval boundary");
    };
    assert_eq!(
        params.presentation,
        SandboxApprovalPresentation::SessionSend {
            session_id: "target".into(),
            input: SessionSendInput::Text {
                text: "exact text".into()
            },
        }
    );
    assert_eq!(params.reason, SandboxApprovalReason::SessionCommunication);
    assert_eq!(
        control.0.lock().unwrap()[0].policy,
        SessionToolSendPolicy::RequireConfirmation
    );
    assert_eq!(control.0.lock().unwrap()[0].approval, None);

    context.set_user_action_response(
        "call-send",
        UserActionResponse::SandboxApproval(SandboxApprovalDecision::AllowOnce),
    );
    assert!(registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .unwrap_err()
        .error()
        .is_code(ErrorCode::PermissionDenied));
    assert_eq!(control.0.lock().unwrap().len(), 1);
    context.set_sandbox_approval_fingerprint("call-send", request_fingerprint.clone());
    let ToolDispatchOutcome::Executed { payload } = registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .unwrap()
    else {
        panic!("expected direct acceptance")
    };
    assert_eq!(
        payload.structured_content().unwrap(),
        &json!({"messageId":"accepted","turn":{"sessionId":"target","turnId":"running"}})
    );
    assert_eq!(
        control.0.lock().unwrap()[1].approval,
        Some(SessionToolSendApproval {
            request_fingerprint,
            decision: SandboxApprovalDecision::AllowOnce,
        })
    );
    context.set_user_action_response(
        "call-send",
        UserActionResponse::Question(talos_types::QuestionAnswer::FreeForm {
            text: "Allow this send".into(),
        }),
    );
    assert!(registry
        .execute_invocation_with_context(invocation.clone(), context.clone())
        .await
        .unwrap_err()
        .error()
        .is_code(ErrorCode::PermissionDenied));
    assert_eq!(control.0.lock().unwrap().len(), 2);
}

#[test]
fn send_rejects_forged_authority_and_invalid_inputs() {
    let valid =
        json!({"action":"send","sessionId":"target","input":{"type":"text","text":"hello"}});
    assert!(SessionTool.validate_input(&valid).is_ok());
    for field in [
        "caller",
        "userId",
        "callId",
        "policy",
        "approval",
        "generation",
        "ruleId",
    ] {
        let mut forged = valid.clone();
        forged[field] = json!("forged");
        assert!(SessionTool
            .validate_input(&forged)
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
    for input in [
        json!({"type":"text","text":"  "}),
        json!({"type":"forward","turn":{"sessionId":"source","turnId":""},"messageId":"m"}),
        json!({"type":"wake","ruleId":"forged"}),
    ] {
        assert!(SessionTool
            .validate_input(&json!({"action":"send","sessionId":"target","input":input}))
            .is_err());
    }
}
