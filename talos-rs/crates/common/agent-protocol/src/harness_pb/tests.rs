use talos_agent_api::{
    AgentEvent, AgentEventPayload, AgentMessage, AgentMessageBlock, AgentMessageBlockContent,
    AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus, AgentPendingInput,
    AgentRunMetrics, AgentToolCall, AgentToolCallArguments, AgentToolResult, AgentTurnFailed,
};
use talos_error::{ErrorCode, TalosError};
use talos_types::{
    AgentPath, AgentTurnRef, AgentUserContent, CollaborationToolResult, JsonContentValue,
    PendingUserAction, SandboxApprovalDecision, SandboxApprovalParams, SandboxApprovalPresentation,
    SandboxApprovalReason, SubagentOutcome, SubagentRef, SubagentSnapshot, TalosContentItem,
    ToolArguments, UserActionParams, UserActionState,
};

use super::*;
use crate::AgentRunSettlement;

#[test]
fn reasoning_token_breakdown_survives_agent_metrics_protobuf() {
    for reasoning_tokens in [None, Some(0), Some(4)] {
        let metrics = AgentRunMetrics {
            usage: talos_types::TokenUsage {
                input_tokens: 12,
                output_tokens: 8,
                total_tokens: 20,
                reasoning_tokens,
                ..Default::default()
            },
            ..Default::default()
        };
        let wire = encode_metrics(metrics.clone());
        assert_eq!(
            wire.usage.as_ref().unwrap().reasoning_tokens,
            reasoning_tokens
        );
        assert_eq!(decode_metrics(Some(wire)).unwrap(), metrics);
    }
}

#[test]
fn bash_log_and_file_byte_cursor_survive_protobuf() {
    use talos_types::talos::{BashOutputCaptureStatus as S, BashOutputLog};
    for capture_status in [
        S::Capturing,
        S::Complete,
        S::Interrupted,
        S::QuotaLimited,
        S::WriteFailed,
    ] {
        let item = TalosContentItem::BashOutput {
            session_id: None,
            status: talos_types::TalosToolTaskStatus::Failed,
            exit_code: Some(7),
            stdout: "tail".into(),
            stderr: String::new(),
            truncated: true,
            elapsed_ms: Some(10),
            output_log: Some(BashOutputLog {
                path: "/workspace/user/tool-output/log".into(),
                relative_path: "tool-output/log".into(),
                total_bytes: 5000000,
                stored_bytes: 1024,
                total_lines: 20,
                capture_status,
                expires_at: 1900000000,
            }),
        };
        assert_eq!(
            decode_tool_content(encode_tool_content(item.clone()).unwrap()).unwrap(),
            item
        );
    }
    let item = TalosContentItem::FileRead {
        path: "output.log".into(),
        offset: 0,
        limit: 0,
        total_lines: None,
        next_byte_offset: Some(4096),
        content: "fragment".into(),
        truncated: true,
    };
    assert_eq!(
        decode_tool_content(encode_tool_content(item.clone()).unwrap()).unwrap(),
        item
    );
}

#[test]
fn rich_message_and_event_survive_typed_protobuf_projection() {
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let child = SubagentRef {
        path: AgentPath::root().join("child").unwrap(),
        session_id: "child-session".into(),
        parent: identity.clone(),
    };
    let message = AgentMessage {
        message_id: "message-1".into(),
        turn_id: "turn-1".into(),
        role: AgentMessageRole::Agent,
        status: AgentMessageStatus::Completed,
        blocks: vec![
            block(
                "user",
                AgentMessageBlockContent::UserContent(AgentUserContent::File {
                    file_id: "file-1".into(),
                }),
            ),
            block(
                "call",
                AgentMessageBlockContent::ToolCall(AgentToolCall {
                    call_id: "call-1".into(),
                    name: "inspect".into(),
                    arguments: AgentToolCallArguments::Complete {
                        value: ToolArguments::new(
                            serde_json::json!({"exact": 9007199254740993_u64}),
                        ),
                    },
                    progress: Vec::new(),
                }),
            ),
            block(
                "result",
                AgentMessageBlockContent::ToolResult(AgentToolResult {
                    metrics: Some(talos_types::ToolExecutionMetrics {
                        queued_at_ms: Some(10000),
                        started_at_ms: Some(10001),
                        finished_at_ms: Some(10003),
                        queue_duration_ms: Some(1.0),
                        execution_duration_ms: Some(2.0),
                    }),
                    call_id: "call-1".into(),
                    tool_name: "inspect".into(),
                    content: vec![
                        TalosContentItem::Json {
                            value: JsonContentValue::new(
                                serde_json::json!({"exact": 9007199254740993_u64}),
                            ),
                        },
                        TalosContentItem::SubagentResult {
                            result: CollaborationToolResult::WaitAgent(SubagentSnapshot {
                                subagent: child,
                                agent_id: "talos".into(),
                                latest_update: None,
                                outcome: SubagentOutcome::Completed {
                                    turn_id: "child-turn".into(),
                                    output: "done".into(),
                                    truncated: false,
                                },
                            }),
                        },
                    ],
                    is_error: false,
                }),
            ),
        ],
        created_at: 1,
        completed_at: Some(2),
    };
    let event = AgentEvent {
        identity,
        sequence: 5,
        occurred_at: 2,
        payload: AgentEventPayload::MessageCompleted(message.clone()),
    };
    assert_eq!(
        decode_message(encode_message(message.clone()).unwrap()).unwrap(),
        message
    );
    assert_eq!(
        decode_event(encode_event(event.clone()).unwrap()).unwrap(),
        event
    );
}

#[test]
fn waiting_and_failed_settlements_keep_business_result_and_user_action() {
    let identity = AgentTurnRef::new("session-1", "turn-1");
    let waiting_event = AgentEvent {
        identity: identity.clone(),
        sequence: 6,
        occurred_at: 3,
        payload: AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction {
            action: PendingUserAction {
                action_id: "action-1".into(),
                call_id: "call-1".into(),
                item_id: None,
                state: UserActionState::Pending,
                params: UserActionParams::SandboxApproval(SandboxApprovalParams {
                    tool_name: "exec".into(),
                    reason: SandboxApprovalReason::NetworkAccess,
                    presentation: SandboxApprovalPresentation::Network {
                        scope: "example.com".into(),
                    },
                    available_decisions: vec![SandboxApprovalDecision::AllowOnce],
                }),
            },
        }),
    };
    let waiting = AgentRunSettlement::WaitingForInput {
        event: waiting_event.clone(),
        metrics: AgentRunMetrics::default(),
    };
    match decode_settlement(encode_settlement(waiting).unwrap()).unwrap() {
        AgentRunSettlement::WaitingForInput { event, .. } => {
            assert_eq!(event, waiting_event);
        }
        _ => panic!("waiting settlement changed variant"),
    }

    let failure = TalosError::new(ErrorCode::ToolExecutionFailed, "Tool failed");
    let failed_event = AgentEvent {
        identity,
        sequence: 7,
        occurred_at: 4,
        payload: AgentEventPayload::TurnFailed(AgentTurnFailed {
            error: failure.to_api_error(),
            retryable: true,
        }),
    };
    let finished = AgentRunSettlement::Finished {
        event: failed_event.clone(),
        metrics: AgentRunMetrics::default(),
        result: Err(failure),
    };
    match decode_settlement(encode_settlement(finished).unwrap()).unwrap() {
        AgentRunSettlement::Finished { event, result, .. } => {
            assert_eq!(event, failed_event);
            assert!(result.unwrap_err().is_code(ErrorCode::ToolExecutionFailed));
        }
        _ => panic!("finished settlement changed variant"),
    }
}

fn block(id: &str, content: AgentMessageBlockContent) -> AgentMessageBlock {
    AgentMessageBlock {
        block_id: id.into(),
        status: AgentMessageBlockStatus::Completed,
        content,
        started_at: 1,
        completed_at: Some(2),
    }
}

#[test]
fn maximum_reasoning_selection_preserves_its_wire_value() {
    let selection = talos_types::ModelSelection::new(
        talos_types::ModelRef {
            provider: "openai".to_owned(),
            id: "gpt-6.2-sol".to_owned(),
        },
        Some(talos_types::ReasoningEffort::Max),
    );
    let wire = encode_model_selection(selection.clone());
    assert_eq!(wire.reasoning_effort, Some(5));
    assert_eq!(decode_model_selection(Some(wire)).unwrap(), selection);
}

#[test]
fn external_permission_preserves_native_options_subject_and_response_over_rpc() {
    use talos_types::{
        ExternalPermissionOption, ExternalPermissionOptionKind, ExternalPermissionParams,
        ExternalPermissionResponse, ExternalPermissionSubject, UserActionResponse,
    };
    for subject in [
        None,
        Some(Box::new(ExternalPermissionSubject::ToolCall {
            call_id: "native-call".into(),
            title: Some("Run".into()),
        })),
        Some(Box::new(ExternalPermissionSubject::Command {
            command: "git status".into(),
            cwd: "/workspace".into(),
            tool_call_id: Some("native-call".into()),
            terminal_id: Some("native-terminal".into()),
        })),
        Some(Box::new(ExternalPermissionSubject::Other {
            kind: "native-kind".into(),
        })),
    ] {
        let pending = AgentPendingInput::UserAction {
            action: PendingUserAction {
                action_id: "permission-1".into(),
                call_id: "native-call".into(),
                item_id: None,
                state: UserActionState::Pending,
                params: UserActionParams::ExternalPermission(ExternalPermissionParams {
                    title: "Permission required".into(),
                    description: Some("Native request".into()),
                    subject,
                    options: [
                        ExternalPermissionOptionKind::AllowOnce,
                        ExternalPermissionOptionKind::AllowAlways,
                        ExternalPermissionOptionKind::RejectOnce,
                        ExternalPermissionOptionKind::RejectAlways,
                        ExternalPermissionOptionKind::Unknown,
                    ]
                    .into_iter()
                    .enumerate()
                    .map(|(index, kind)| ExternalPermissionOption {
                        id: format!("native/option:{index}"),
                        label: format!("Native option {index}"),
                        kind,
                    })
                    .collect(),
                }),
            },
        };
        assert_eq!(
            decode_pending_input(encode_pending_input(pending.clone())).unwrap(),
            pending
        );
    }
    for response in [
        ExternalPermissionResponse::SelectedOption {
            option_id: "native/option:1".into(),
        },
        ExternalPermissionResponse::Cancelled,
    ] {
        let input = AgentUserContent::UserActionResponse {
            action_id: "permission-1".into(),
            response: UserActionResponse::ExternalPermission(response),
        };
        assert_eq!(
            decode_user_content(encode_user_content(input.clone())).unwrap(),
            input
        );
    }
}

#[test]
fn form_user_action_params_and_responses_survive_protobuf_and_reject_non_finite_numbers() {
    use std::collections::BTreeMap;
    use talos_types::{
        UserActionResponse, UserFormField, UserFormFieldKind, UserFormNumber, UserFormOption,
        UserFormParams, UserFormResponse, UserFormTextFormat, UserFormValue,
    };

    let form = UserFormParams {
        title: "Deploy Config".into(),
        description: Some("Set rollout targets".into()),
        fields: vec![
            UserFormField {
                name: "email".into(),
                label: "Email".into(),
                description: Some("Notify address".into()),
                required: true,
                kind: UserFormFieldKind::Text {
                    min_length: Some(3),
                    max_length: Some(64),
                    format: Some(UserFormTextFormat::Email),
                    default: Some("ops@example.com".into()),
                },
            },
            UserFormField {
                name: "env".into(),
                label: "Env".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::SingleSelect {
                    options: vec![UserFormOption {
                        id: "prod".into(),
                        label: "Production".into(),
                        description: None,
                    }],
                    default: Some("prod".into()),
                },
            },
            UserFormField {
                name: "regions".into(),
                label: "Regions".into(),
                description: None,
                required: false,
                kind: UserFormFieldKind::MultiSelect {
                    options: vec![UserFormOption {
                        id: "us".into(),
                        label: "US".into(),
                        description: Some("North America".into()),
                    }],
                    min_items: Some(0),
                    max_items: Some(1),
                    default: Some(vec![]),
                },
            },
            UserFormField {
                name: "dryRun".into(),
                label: "Dry Run".into(),
                description: None,
                required: false,
                kind: UserFormFieldKind::Boolean {
                    default: Some(false),
                },
            },
            UserFormField {
                name: "replicas".into(),
                label: "Replicas".into(),
                description: None,
                required: true,
                kind: UserFormFieldKind::Number {
                    integer: true,
                    minimum: Some(UserFormNumber::new(1.0).unwrap()),
                    maximum: Some(UserFormNumber::new(10.0).unwrap()),
                    default: Some(UserFormNumber::new(2.0).unwrap()),
                },
            },
        ],
    };
    let pending = AgentPendingInput::UserAction {
        action: PendingUserAction {
            action_id: "form-1".into(),
            call_id: "call-form-1".into(),
            item_id: Some("item-1".into()),
            state: UserActionState::Pending,
            params: UserActionParams::Form(form),
        },
    };
    assert_eq!(
        decode_pending_input(encode_pending_input(pending.clone())).unwrap(),
        pending
    );

    for response in [
        UserFormResponse::Submitted {
            values: BTreeMap::from([
                ("email".into(), UserFormValue::Text("a@b.co".into())),
                ("env".into(), UserFormValue::Single("prod".into())),
                ("regions".into(), UserFormValue::Multi(vec!["us".into()])),
                ("dryRun".into(), UserFormValue::Boolean(true)),
                (
                    "replicas".into(),
                    UserFormValue::Number(UserFormNumber::new(3.0).unwrap()),
                ),
            ]),
        },
        UserFormResponse::Cancelled,
    ] {
        let input = AgentUserContent::UserActionResponse {
            action_id: "form-1".into(),
            response: UserActionResponse::Form(response),
        };
        assert_eq!(
            decode_user_content(encode_user_content(input.clone())).unwrap(),
            input
        );
    }

    let invalid_value = agent_pb::UserFormValue {
        value: Some(agent_pb::user_form_value::Value::Number(f64::NAN)),
    };
    assert!(decode_user_form_value(invalid_value).is_err());
}

#[test]
fn session_send_approval_survives_wire_roundtrip_with_exact_payload() {
    for input in [
        talos_types::SessionSendInput::Text {
            text: "Send exactly this text\n\"quoted\"".into(),
        },
        talos_types::SessionSendInput::Forward {
            turn: AgentTurnRef::new("source", "source-turn"),
            message_id: "original-message".into(),
        },
    ] {
        let event = AgentEvent {
            identity: AgentTurnRef::new("caller", "caller-turn"),
            sequence: 6,
            occurred_at: 3,
            payload: AgentEventPayload::WaitingForInput(AgentPendingInput::UserAction {
                action: PendingUserAction {
                    action_id: "approval-action".into(),
                    call_id: "session-call".into(),
                    item_id: None,
                    state: UserActionState::Pending,
                    params: UserActionParams::SandboxApproval(SandboxApprovalParams {
                        tool_name: "session".into(),
                        reason: SandboxApprovalReason::SessionCommunication,
                        presentation: SandboxApprovalPresentation::SessionSend {
                            session_id: "target".into(),
                            input,
                        },
                        available_decisions: vec![
                            SandboxApprovalDecision::AllowOnce,
                            SandboxApprovalDecision::Deny,
                            SandboxApprovalDecision::Cancel,
                        ],
                    }),
                },
            }),
        };
        assert_eq!(
            decode_event(encode_event(event.clone()).unwrap()).unwrap(),
            event
        );
    }
}
