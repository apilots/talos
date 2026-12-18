use std::sync::{Arc, Mutex};

use serde_json::json;
use talos_error::ErrorCode;
use talos_types::{
    AgentCaller, AgentTurnRef, SessionToolListItem, SessionToolListRequest, SessionToolListResult,
    SessionToolReadItem, SessionToolReadRequest, SessionToolReadResult, SessionToolReadRole,
};

use super::*;
use crate::{
    register_core_local_tools, SessionControl, SessionListFuture, SessionReadFuture,
    ToolDispatchOutcome, ToolRegistry,
};

struct RecordingSessionControl {
    list_requests: Mutex<Vec<SessionToolListRequest>>,
    list_result: Mutex<SessionToolListResult>,
    read_requests: Mutex<Vec<SessionToolReadRequest>>,
    read_result: Mutex<SessionToolReadResult>,
}

impl RecordingSessionControl {
    fn new_list(result: SessionToolListResult) -> Self {
        Self {
            list_requests: Mutex::new(Vec::new()),
            list_result: Mutex::new(result),
            read_requests: Mutex::new(Vec::new()),
            read_result: Mutex::new(SessionToolReadResult {
                data: Vec::new(),
                next_cursor: None,
                active_turn: None,
            }),
        }
    }

    fn new_read(result: SessionToolReadResult) -> Self {
        Self {
            list_requests: Mutex::new(Vec::new()),
            list_result: Mutex::new(SessionToolListResult {
                data: Vec::new(),
                next_cursor: None,
            }),
            read_requests: Mutex::new(Vec::new()),
            read_result: Mutex::new(result),
        }
    }
}

impl SessionControl for RecordingSessionControl {
    fn list<'a>(&'a self, request: SessionToolListRequest) -> SessionListFuture<'a> {
        self.list_requests.lock().unwrap().push(request);
        let result = self.list_result.lock().unwrap().clone();
        Box::pin(async move { Ok(result) })
    }

    fn read<'a>(&'a self, request: SessionToolReadRequest) -> SessionReadFuture<'a> {
        self.read_requests.lock().unwrap().push(request);
        let result = self.read_result.lock().unwrap().clone();
        Box::pin(async move { Ok(result) })
    }
}

#[test]
fn schema_exposes_session_actions_with_strict_validation() {
    let schema = SessionTool.parameters_schema().unwrap();
    assert_eq!(schema["type"], "object");
    assert_eq!(schema["additionalProperties"], false);
    assert!(schema.get("oneOf").is_none());
    assert_eq!(schema["required"], json!(["action"]));
    assert_eq!(
        schema["properties"]["action"]["enum"],
        json!(["list", "read", "send"])
    );
    assert_eq!(schema["properties"]["limit"]["minimum"], 1);
    assert_eq!(
        schema["properties"]["projectId"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(
        schema["properties"]["cursor"]["type"],
        json!(["string", "null"])
    );
    assert_eq!(schema["properties"]["sessionId"]["type"], "string");
    assert!(SessionTool
        .validate_input(&json!({"action": "list"}))
        .is_ok());
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": "s1"}))
        .is_ok());
    assert!(SessionTool
        .validate_input(&json!({
            "action": "read",
            "sessionId": "s1",
            "cursor": "cur-1",
            "limit": 10
        }))
        .is_ok());
    assert!(SessionTool
        .validate_input(&json!({"action": "send", "sessionId": "s1"}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "list", "userId": "bob"}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "list", "sessionId": "s1"}))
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
    assert!(SessionTool
        .validate_input(&json!({"action": "read"}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": ""}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": "   "}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": "s1", "projectId": "p1"}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": "s1", "userId": "bob"}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": "s1", "limit": 0}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": "s1", "cursor": ""}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidCursor));
    assert!(SessionTool
        .validate_input(&json!({"action": "read", "sessionId": "s1", "cursor": "   "}))
        .unwrap_err()
        .is_code(ErrorCode::InvalidCursor));
}

#[tokio::test]
async fn forwards_trusted_caller_and_scope_without_approval_prompt() {
    let registry = ToolRegistry::new();
    register_core_local_tools(&registry);
    let control = Arc::new(RecordingSessionControl::new_list(SessionToolListResult {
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
        *control.list_requests.lock().unwrap(),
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
    assert!(control.read_requests.lock().unwrap().is_empty());
    assert_eq!(
        payload.structured_content().unwrap(),
        &json!({
            "data": [{"sessionId": "s-target", "hasActiveTurn": true}],
            "nextCursor": "cursor-1"
        })
    );
}

#[tokio::test]
async fn read_forwards_trusted_caller_and_projects_response_without_approval() {
    let registry = ToolRegistry::new();
    register_core_local_tools(&registry);
    let control = Arc::new(RecordingSessionControl::new_read(SessionToolReadResult {
        data: vec![
            SessionToolReadItem {
                turn: AgentTurnRef::new("s-target", "turn-a"),
                message_id: "msg-1".into(),
                role: SessionToolReadRole::User,
                text: "hello".into(),
                truncated: false,
            },
            SessionToolReadItem {
                turn: AgentTurnRef::new("s-target", "turn-a"),
                message_id: "msg-2".into(),
                role: SessionToolReadRole::Agent,
                text: "world".into(),
                truncated: true,
            },
        ],
        next_cursor: Some("cursor-2".into()),
        active_turn: Some(AgentTurnRef::new("s-target", "turn-b")),
    }));
    registry.set_session_control(control.clone());

    let invocation = registry
        .build_function_invocation(
            "call-read-1",
            "session",
            json!({"action": "read", "sessionId": "s-target", "cursor": "cursor-1", "limit": 25}),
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
        panic!("session read must execute directly without approval UI");
    };

    assert!(control.list_requests.lock().unwrap().is_empty());
    assert_eq!(
        *control.read_requests.lock().unwrap(),
        vec![SessionToolReadRequest {
            caller: AgentCaller {
                session_id: "s-caller".into(),
                turn_id: "turn-1".into(),
                agent_id: "agent-1".into(),
            },
            user_id: "alice".into(),
            max_output_bytes: MAX_MODEL_TOOL_BYTES,
            session_id: "s-target".into(),
            cursor: Some("cursor-1".into()),
            limit: Some(25),
        }]
    );
    assert_eq!(
        payload.structured_content().unwrap(),
        &json!({
            "data": [
                {
                    "turn": {"sessionId": "s-target", "turnId": "turn-a"},
                    "messageId": "msg-1",
                    "role": "user",
                    "text": "hello",
                    "truncated": false
                },
                {
                    "turn": {"sessionId": "s-target", "turnId": "turn-a"},
                    "messageId": "msg-2",
                    "role": "agent",
                    "text": "world",
                    "truncated": true
                }
            ],
            "nextCursor": "cursor-2",
            "activeTurn": {"sessionId": "s-target", "turnId": "turn-b"}
        })
    );
}

#[tokio::test]
async fn rejects_missing_trusted_caller_or_exceeded_payload_budget() {
    let registry = ToolRegistry::new();
    register_core_local_tools(&registry);
    let control = Arc::new(RecordingSessionControl::new_list(SessionToolListResult {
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

#[tokio::test]
async fn read_rejects_missing_trusted_caller_or_exceeded_payload_budget() {
    let registry = ToolRegistry::new();
    register_core_local_tools(&registry);
    let control = Arc::new(RecordingSessionControl::new_read(SessionToolReadResult {
        data: vec![SessionToolReadItem {
            turn: AgentTurnRef::new("s-target", "turn-a"),
            message_id: "msg-1".into(),
            role: SessionToolReadRole::Agent,
            text: "x".repeat(MAX_SESSION_RESULT_BYTES),
            truncated: false,
        }],
        next_cursor: None,
        active_turn: None,
    }));
    registry.set_session_control(control);

    let invocation = registry
        .build_function_invocation(
            "call-read-missing",
            "session",
            json!({"action": "read", "sessionId": "s-target"}),
        )
        .unwrap();
    let missing_caller = registry.build_context("s-caller", "alice", None);
    let err = registry
        .execute_invocation_with_context(invocation, missing_caller)
        .await
        .unwrap_err();
    assert!(err.error().is_code(ErrorCode::PermissionDenied));

    let invocation = registry
        .build_function_invocation(
            "call-read-oversized",
            "session",
            json!({"action": "read", "sessionId": "s-target"}),
        )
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
