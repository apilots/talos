use std::sync::{Arc, Mutex};

use serde_json::json;
use talos_error::ErrorCode;
use talos_types::{
    AgentCaller, SessionToolListItem, SessionToolListRequest, SessionToolListResult,
};

use super::*;
use crate::{
    register_core_local_tools, SessionControl, SessionListFuture, ToolDispatchOutcome, ToolRegistry,
};

struct RecordingSessionControl {
    requests: Mutex<Vec<SessionToolListRequest>>,
    result: Mutex<SessionToolListResult>,
}

impl RecordingSessionControl {
    fn new(result: SessionToolListResult) -> Self {
        Self {
            requests: Mutex::new(Vec::new()),
            result: Mutex::new(result),
        }
    }
}

impl SessionControl for RecordingSessionControl {
    fn list<'a>(&'a self, request: SessionToolListRequest) -> SessionListFuture<'a> {
        self.requests.lock().unwrap().push(request);
        let result = self.result.lock().unwrap().clone();
        Box::pin(async move { Ok(result) })
    }
}

#[test]
fn schema_exposes_only_tagged_list_action_and_rejects_other_actions() {
    let schema = SessionTool.parameters_schema().unwrap();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["properties"]["action"]["enum"], json!(["list"]));
    assert_eq!(schema["properties"]["limit"]["minimum"], 1);
    assert!(SessionTool
        .validate_input(&json!({"action": "list"}))
        .is_ok());
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": "s1"}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "send", "sessionId": "s1"}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "list", "userId": "bob"}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "list", "limit": 0}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "list", "projectId": "   "}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "list", "cursor": ""}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidCursor));
}

#[tokio::test]
async fn forwards_trusted_caller_and_scope_without_approval_prompt() {
    let registry = ToolRegistry::new();
    register_core_local_tools(&registry);
    let control = Arc::new(RecordingSessionControl::new(SessionToolListResult {
        data: vec![SessionToolListItem {
            session_id: "s-target".into(),
            has_active_turn: true,
        }],
        next_cursor: Some("cursor-1".into()),
    }));
    registry.set_session_control(control.clone());

    let invocation = registry
        .build_function_invocation(
            "call-list-1",
            "session",
            json!({"action": "list", "projectId": "proj-1", "limit": 10}),
        )
        .unwrap();
    let context = registry
        .build_context("s-caller", "alice", None)
        .with_turn_id("turn-1")
        .with_agent_id("agent-1");

    let ToolDispatchOutcome::Executed { payload } = registry
        .execute_invocation_with_context(invocation, context)
        .await
        .unwrap()
    else {
        panic!("session list must execute directly without approval UI");
    };

    assert_eq!(
        *control.requests.lock().unwrap(),
        vec![SessionToolListRequest {
            max_output_bytes: MAX_MODEL_TOOL_BYTES,
            caller: AgentCaller {
                session_id: "s-caller".into(),
                turn_id: "turn-1".into(),
                agent_id: "agent-1".into(),
            },
            user_id: "alice".into(),
            requested_project_id: Some("proj-1".into()),
            cursor: None,
            limit: Some(10),
        }]
    );
    assert_eq!(
        payload.structured_content().unwrap(),
        &json!({
            "data": [{"sessionId": "s-target", "hasActiveTurn": true}],
            "nextCursor": "cursor-1"
        })
    );
}

#[tokio::test]
async fn rejects_missing_trusted_caller_or_exceeded_payload_budget() {
    let registry = ToolRegistry::new();
    register_core_local_tools(&registry);
    let control = Arc::new(RecordingSessionControl::new(SessionToolListResult {
        data: (0..300)
            .map(|i| SessionToolListItem {
                session_id: format!("session-with-long-identifier-{i:04}"),
                has_active_turn: false,
            })
            .collect(),
        next_cursor: None,
    }));
    registry.set_session_control(control);

    let invocation = registry
        .build_function_invocation("call-missing", "session", json!({"action": "list"}))
        .unwrap();
    let missing_caller = registry.build_context("s-caller", "alice", None);
    let err = registry
        .execute_invocation_with_context(invocation, missing_caller)
        .await
        .unwrap_err();
    assert!(err.error().is_code(ErrorCode::PermissionDenied));

    let invocation = registry
        .build_function_invocation("call-oversized", "session", json!({"action": "list"}))
        .unwrap();
    let valid_ctx = registry
        .build_context("s-caller", "alice", None)
        .with_turn_id("turn-1")
        .with_agent_id("agent-1");
    let err = registry
        .execute_invocation_with_context(invocation, valid_ctx)
        .await
        .unwrap_err();
    assert!(err.error().is_code(ErrorCode::ToolExecutionFailed));
}
