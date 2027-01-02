use std::sync::{Arc, Mutex};

use serde_json::json;
use talos_types::{
    AgentProviderKind, AgentTreeSnapshot, AgentTurnRef, FollowUpSubagentRequest,
    InterruptSubagentRequest, ListSubagentsRequest, SendMessageResult, SendSubagentMessageRequest,
    SpawnSubagentRequest, SubagentOutcome, SubagentRef, SubagentSnapshot, SubagentSpawnResult,
    WaitSubagentRequest,
};

use super::*;
use crate::{AgentControl, AgentControlFuture};

#[derive(Debug, PartialEq, Eq)]
enum Call {
    Spawn(SpawnSubagentRequest),
    SendMessage(SendSubagentMessageRequest),
    Wait(WaitSubagentRequest),
    Interrupt(InterruptSubagentRequest),
    FollowUp(FollowUpSubagentRequest),
    List(ListSubagentsRequest),
}

#[derive(Default)]
struct RecordingControl {
    calls: Mutex<Vec<Call>>,
    send_error: Mutex<Option<TalosError>>,
}

impl AgentControl for RecordingControl {
    fn spawn(&self, request: SpawnSubagentRequest) -> AgentControlFuture<'_, SubagentSpawnResult> {
        let result = SubagentSpawnResult {
            subagent: SubagentRef {
                path: "/root/research".parse().unwrap(),
                session_id: "child-1".to_string(),
                parent: request.caller.turn_ref(),
            },
            provider_kind: request.caller.provider_kind,
            bound_agent_id: request.caller.bound_agent_id.clone(),
            turn: AgentTurnRef {
                session_id: "child-1".to_string(),
                turn_id: "child-turn".to_string(),
            },
        };
        self.calls.lock().unwrap().push(Call::Spawn(request));
        Box::pin(async move { Ok(result) })
    }

    fn wait(&self, request: WaitSubagentRequest) -> AgentControlFuture<'_, SubagentSnapshot> {
        let provider_kind = request.caller.provider_kind;
        let bound_agent_id = request.caller.bound_agent_id.clone();
        self.calls.lock().unwrap().push(Call::Wait(request));
        Box::pin(async move {
            Ok(SubagentSnapshot {
                subagent: child_ref(),
                provider_kind,
                bound_agent_id,
                latest_update: None,
                outcome: SubagentOutcome::Running {
                    turn_id: "child-turn".to_string(),
                },
            })
        })
    }

    fn send_message(
        &self,
        request: SendSubagentMessageRequest,
    ) -> AgentControlFuture<'_, SendMessageResult> {
        let error = self.send_error.lock().unwrap().take();
        let result = SendMessageResult {
            subagent: child_ref(),
            provider_kind: request.caller.provider_kind,
            bound_agent_id: request.caller.bound_agent_id.clone(),
            turn: AgentTurnRef {
                session_id: "child-1".to_string(),
                turn_id: "child-turn".to_string(),
            },
            accepted: true,
        };
        self.calls.lock().unwrap().push(Call::SendMessage(request));
        Box::pin(async move {
            if let Some(error) = error {
                Err(error)
            } else {
                Ok(result)
            }
        })
    }

    fn interrupt(
        &self,
        request: InterruptSubagentRequest,
    ) -> AgentControlFuture<'_, SubagentSnapshot> {
        let subagent = child_ref();
        let provider_kind = request.caller.provider_kind;
        let bound_agent_id = request.caller.bound_agent_id.clone();
        self.calls.lock().unwrap().push(Call::Interrupt(request));
        Box::pin(async move {
            Ok(SubagentSnapshot {
                subagent,
                provider_kind,
                bound_agent_id,
                latest_update: None,
                outcome: SubagentOutcome::Cancelling {
                    turn_id: "child-turn".to_string(),
                },
            })
        })
    }

    fn follow_up(
        &self,
        request: FollowUpSubagentRequest,
    ) -> AgentControlFuture<'_, SubagentSnapshot> {
        let subagent = child_ref();
        let provider_kind = request.caller.provider_kind;
        let bound_agent_id = request.caller.bound_agent_id.clone();
        self.calls.lock().unwrap().push(Call::FollowUp(request));
        Box::pin(async move {
            Ok(SubagentSnapshot {
                subagent,
                provider_kind,
                bound_agent_id,
                latest_update: None,
                outcome: SubagentOutcome::Completed {
                    turn_id: "follow-up-turn".to_string(),
                    output: "done".to_string(),
                    truncated: false,
                },
            })
        })
    }

    fn list(&self, request: ListSubagentsRequest) -> AgentControlFuture<'_, AgentTreeSnapshot> {
        self.calls.lock().unwrap().push(Call::List(request));
        Box::pin(async {
            Ok(AgentTreeSnapshot {
                children: Vec::new(),
            })
        })
    }
}

fn child_ref() -> SubagentRef {
    SubagentRef {
        path: "/root/research".parse().unwrap(),
        session_id: "child-1".to_string(),
        parent: AgentTurnRef {
            session_id: "parent-1".to_string(),
            turn_id: "parent-turn".to_string(),
        },
    }
}

async fn execute(
    name: &str,
    input: Value,
    control: Arc<RecordingControl>,
) -> TalosResult<ToolOutputPayload> {
    let tool = subagent_tools()
        .into_iter()
        .find(|tool| tool.name() == name)
        .unwrap();
    tool.execute_payload(
        input,
        ToolContext::new("parent-1", "user-1")
            .with_turn_id("parent-turn")
            .with_provider_kind(AgentProviderKind::Kernel)
            .with_bound_agent_id("default")
            .with_agent_control(control),
    )
    .await
}

#[tokio::test]
async fn all_tools_delegate_with_trusted_parent_identity() {
    let control = Arc::new(RecordingControl::default());
    let outputs = [
        execute(
            "spawn_agent",
            json!({ "taskName": "research", "prompt": "Review" }),
            control.clone(),
        )
        .await
        .unwrap(),
        execute(
            "send_message",
            json!({
                "target": { "type": "directChild", "name": "research" },
                "message": "Focus on tests"
            }),
            control.clone(),
        )
        .await
        .unwrap(),
        execute(
            "wait_agent",
            json!({
                "target": { "type": "directChild", "name": "research" },
                "timeoutMs": 10
            }),
            control.clone(),
        )
        .await
        .unwrap(),
        execute(
            "interrupt_agent",
            json!({ "target": { "type": "directChild", "name": "research" } }),
            control.clone(),
        )
        .await
        .unwrap(),
        execute(
            "followup_task",
            json!({
                "target": { "type": "directChild", "name": "research" },
                "prompt": "Review tests"
            }),
            control.clone(),
        )
        .await
        .unwrap(),
        execute("list_agents", json!({}), control.clone())
            .await
            .unwrap(),
    ];

    let results = outputs
        .iter()
        .map(|output| {
            serde_json::from_str::<CollaborationToolResult>(output.content())
                .expect("decode collaboration result")
        })
        .collect::<Vec<_>>();
    assert!(matches!(results[0], CollaborationToolResult::SpawnAgent(_)));
    assert!(matches!(
        results[1],
        CollaborationToolResult::SendMessage(_)
    ));
    assert!(matches!(results[2], CollaborationToolResult::WaitAgent(_)));
    assert!(matches!(
        results[3],
        CollaborationToolResult::InterruptAgent(_)
    ));
    assert!(matches!(
        results[4],
        CollaborationToolResult::FollowupTask(_)
    ));
    assert!(matches!(results[5], CollaborationToolResult::ListAgents(_)));

    let calls = control.calls.lock().unwrap();
    assert!(matches!(
        &calls[0],
        Call::Spawn(request)
            if request.caller.session_id == "parent-1"
                && request.caller.turn_id == "parent-turn"
                && request.caller.provider_kind == talos_types::AgentProviderKind::Kernel
                && request.caller.bound_agent_id.as_deref() == Some("default")
    ));
    assert!(matches!(
        &calls[1],
        Call::SendMessage(request)
            if request.caller.session_id == "parent-1"
                && matches!(&request.target, talos_types::SendMessageTarget::Subagent(target) if target.as_str() == "research")
                && request.message == "Focus on tests"
    ));
    assert!(matches!(
        &calls[2],
        Call::Wait(request)
            if request.caller.session_id == "parent-1"
                && request.target.as_str() == "research"
                && request.timeout_ms == 10
    ));
    assert!(matches!(
        &calls[3],
        Call::Interrupt(request) if request.caller.session_id == "parent-1"
    ));
    assert!(matches!(
        &calls[4],
        Call::FollowUp(request) if request.caller.session_id == "parent-1"
    ));
    assert!(matches!(
        &calls[5],
        Call::List(request) if request.caller.session_id == "parent-1"
    ));
}

#[tokio::test]
async fn turn_bound_tools_require_a_trusted_turn() {
    let control = Arc::new(RecordingControl::default());
    let tool = subagent_tools()
        .into_iter()
        .find(|tool| tool.name() == "spawn_agent")
        .unwrap();

    let error = tool
        .execute_payload(
            json!({ "taskName": "research", "prompt": "Review" }),
            ToolContext::new("parent-1", "user-1")
                .with_provider_kind(AgentProviderKind::Kernel)
                .with_bound_agent_id("default")
                .with_agent_control(control.clone()),
        )
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::ToolExecutionFailed));
    assert!(control.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn turn_bound_tools_require_a_trusted_agent() {
    let control = Arc::new(RecordingControl::default());
    let tool = subagent_tools()
        .into_iter()
        .find(|tool| tool.name() == "spawn_agent")
        .unwrap();

    let error = tool
        .execute_payload(
            json!({ "taskName": "research", "prompt": "Review" }),
            ToolContext::new("parent-1", "user-1")
                .with_turn_id("parent-turn")
                .with_agent_control(control.clone()),
        )
        .await
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::ToolExecutionFailed));
    assert!(control.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn spawn_forwards_only_an_explicit_model_selection() {
    let control = Arc::new(RecordingControl::default());
    let selection = json!({"modelRef":{"provider":"local","id":"code"},"reasoningEffort":"high"});
    execute(
        "spawn_agent",
        json!({"taskName":"review","prompt":"Review","modelSelection":selection}),
        control.clone(),
    )
    .await
    .unwrap();
    execute(
        "spawn_agent",
        json!({"taskName":"check","prompt":"Check"}),
        control.clone(),
    )
    .await
    .unwrap();
    let calls = control.calls.lock().unwrap();
    let [Call::Spawn(explicit), Call::Spawn(inherited)] = calls.as_slice() else {
        panic!("expected two spawn calls")
    };
    assert_eq!(
        explicit.model_selection,
        Some(serde_json::from_value(selection).unwrap())
    );
    assert!(inherited.model_selection.is_none());
}

#[tokio::test]
async fn spawn_forwards_history_selection_independently_of_model() {
    let control = Arc::new(RecordingControl::default());
    for selection in [None, Some("none"), Some("all")] {
        let mut input = json!({"taskName":"review","prompt":"Review"});
        if let Some(selection) = selection {
            input["forkTurns"] = json!(selection);
        }
        execute("spawn_agent", input, control.clone())
            .await
            .unwrap();
    }
    let calls = control.calls.lock().unwrap();
    let [Call::Spawn(omitted), Call::Spawn(none), Call::Spawn(all)] = calls.as_slice() else {
        panic!("expected three spawn calls")
    };
    assert_eq!(omitted.fork_turns, talos_types::ForkTurns::None);
    assert_eq!(none.fork_turns, talos_types::ForkTurns::None);
    assert_eq!(all.fork_turns, talos_types::ForkTurns::All);
    assert!(all.model_selection.is_none());
}

#[tokio::test]
async fn spawn_uses_the_runtime_call_identity() {
    let control = Arc::new(RecordingControl::default());
    let tool = subagent_tools()
        .into_iter()
        .find(|tool| tool.name() == "spawn_agent")
        .unwrap();
    let mut context = ToolContext::new("parent-1", "user-1")
        .with_turn_id("parent-turn")
        .with_provider_kind(AgentProviderKind::Kernel)
        .with_agent_control(control.clone());
    context.bind_current_call_id("runtime-call");
    tool.execute_payload(json!({"taskName":"review","prompt":"Review"}), context)
        .await
        .unwrap();
    let calls = control.calls.lock().unwrap();
    let [Call::Spawn(request)] = calls.as_slice() else {
        panic!("expected one spawn call")
    };
    assert_eq!(request.call_id.as_deref(), Some("runtime-call"));
}

#[test]
fn spawn_agent_schema_has_optional_model_and_history_selection() {
    let schema = subagent_tools()
        .into_iter()
        .find(|tool| tool.name() == "spawn_agent")
        .unwrap()
        .parameters_schema()
        .unwrap();
    let properties = schema["properties"].as_object().unwrap();

    assert_eq!(
        properties.keys().cloned().collect::<Vec<_>>(),
        [
            "forkTurns".to_string(),
            "modelSelection".to_string(),
            "prompt".to_string(),
            "taskName".to_string()
        ]
    );
    assert_eq!(schema["required"], json!(["prompt", "taskName"]));
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(
        schema["definitions"]["ForkTurns"]["enum"],
        json!(["none", "all"])
    );
}

#[test]
fn send_message_schema_is_strongly_typed_and_bounded() {
    let schema = subagent_tools()
        .into_iter()
        .find(|tool| tool.name() == "send_message")
        .unwrap()
        .parameters_schema()
        .unwrap();

    assert_eq!(schema["required"], json!(["message", "target"]));
    assert_eq!(schema["additionalProperties"], false);
    assert_eq!(schema["properties"]["message"]["maxLength"], 32768);
    assert_eq!(
        schema["properties"]["target"]["$ref"],
        "#/definitions/SendMessageTarget"
    );
    assert_eq!(
        schema["definitions"]["SendMessageTarget"]["anyOf"],
        json!([{"$ref":"#/definitions/AgentTarget"}, {"$ref":"#/definitions/RelativeAgentTarget"}])
    );
    assert_eq!(
        schema["definitions"]["AgentTarget"]["oneOf"][0]["properties"]["type"]["enum"],
        json!(["directChild"])
    );
    assert_eq!(
        schema["definitions"]["RelativeAgentTarget"]["oneOf"][0]["properties"]["type"]["enum"],
        json!(["parent"])
    );
}

#[tokio::test]
async fn spawn_agent_rejects_model_selected_agent_id() {
    let control = Arc::new(RecordingControl::default());

    let error = execute(
        "spawn_agent",
        json!({
            "taskName": "research",
            "agentId": "reviewer",
            "prompt": "Review"
        }),
        control.clone(),
    )
    .await
    .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::ToolExecutionFailed));
    assert!(control.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn send_message_rejects_unknown_fields() {
    let control = Arc::new(RecordingControl::default());

    let spoofed = json!({"target":{"type":"parent","sessionId":"other"},"message":"update"});
    assert!(execute("send_message", spoofed, control.clone())
        .await
        .is_err());
    let error = execute(
        "send_message",
        json!({
            "target": { "type": "directChild", "name": "research" },
            "message": "Review",
            "agentId": "reviewer"
        }),
        control.clone(),
    )
    .await
    .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::ToolExecutionFailed));
    assert!(control.calls.lock().unwrap().is_empty());
}

#[tokio::test]
async fn send_message_propagates_the_control_error() {
    let control = Arc::new(RecordingControl::default());
    *control.send_error.lock().unwrap() = Some(TalosError::new(
        talos_error::ErrorCode::Conflict,
        "message input closed".to_string(),
    ));

    let error = execute(
        "send_message",
        json!({
            "target": { "type": "directChild", "name": "research" },
            "message": "Review"
        }),
        control,
    )
    .await
    .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::Conflict));
    assert_eq!(error.diagnostic_message(), "message input closed");
}

#[test]
fn collaboration_payload_rejects_the_complete_oversized_result() {
    let result = CollaborationToolResult::WaitAgent(SubagentSnapshot {
        subagent: child_ref(),
        provider_kind: AgentProviderKind::Kernel,
        bound_agent_id: Some("reviewer".to_string()),
        latest_update: None,
        outcome: SubagentOutcome::Completed {
            turn_id: "child-turn".to_string(),
            output: "x".repeat(MAX_COLLABORATION_RESULT_BYTES),
            truncated: false,
        },
    });

    let error = collaboration_payload(result).unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::ToolExecutionFailed));
}

#[test]
fn spawn_catalog_advertises_routing_ids_and_efforts_without_provider_request_data() {
    let registry = crate::ToolRegistry::new().with_subagent_models(|| {
        let mut config = talos_types::TalosConfig::default();
        config.llm.anthropic.models = vec![serde_json::from_value(json!({
            "id":"code-test", "name":"Coding", "context_window":32000, "reasoning":true,
            "reasoning_efforts":["medium","high"],"request_parameters":{"sensitive":"do-not-expose"}
        }))
        .unwrap()];
        talos_types::resolve_model_catalog(&config.llm)
    });
    crate::register_subagent_tools(&registry);
    let description = registry
        .get_tool_definitions()
        .into_iter()
        .find(|tool| tool.name == "spawn_agent")
        .unwrap()
        .description;
    for field in [
        "inherit",
        "modelSelection",
        "anthropic",
        "code-test",
        "Coding",
        "high",
    ] {
        assert!(description.contains(field), "{field}");
    }
    assert!(!description.contains("do-not-expose"));
}
