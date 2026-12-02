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
        execution_model: Some(talos_types::ModelRef {
            provider: "local".into(),
            id: "actual".into(),
        }),
        event: waiting_event.clone(),
        metrics: AgentRunMetrics::default(),
    };
    let mut malformed = encode_settlement(waiting.clone()).unwrap();
    let agent_pb::settlement::Result::Waiting(receipt) = malformed.result.as_mut().unwrap() else {
        panic!("expected the waiting receipt");
    };
    receipt.execution_model.as_mut().unwrap().provider.clear();
    assert!(decode_settlement(malformed)
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    match decode_settlement(encode_settlement(waiting).unwrap()).unwrap() {
        AgentRunSettlement::WaitingForInput {
            event,
            execution_model,
            ..
        } => {
            assert_eq!(
                (event, execution_model),
                (
                    waiting_event,
                    Some(talos_types::ModelRef {
                        provider: "local".into(),
                        id: "actual".into()
                    })
                )
            );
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
        execution_model: Some(talos_types::ModelRef {
            provider: "local".into(),
            id: "actual".into(),
        }),
        event: failed_event.clone(),
        metrics: AgentRunMetrics::default(),
        result: Err(failure),
    };
    match decode_settlement(encode_settlement(finished).unwrap()).unwrap() {
        AgentRunSettlement::Finished {
            event,
            result,
            execution_model,
            ..
        } => {
            assert_eq!(
                (event, execution_model),
                (
                    failed_event,
                    Some(talos_types::ModelRef {
                        provider: "local".into(),
                        id: "actual".into()
                    })
                )
            );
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
fn live_action_blocks_preserve_identity_options_and_lifecycle_over_protobuf() {
    for state in [
        UserActionState::Pending,
        UserActionState::ResponseAccepted,
        UserActionState::Resolved,
        UserActionState::Cancelled,
    ] {
        let message = AgentMessage {
            message_id: "live-approval".into(),
            turn_id: "turn-1".into(),
            role: AgentMessageRole::Agent,
            status: AgentMessageStatus::InProgress,
            created_at: 1,
            completed_at: None,
            blocks: vec![AgentMessageBlock {
                block_id: "approval-block".into(),
                status: AgentMessageBlockStatus::Running,
                started_at: 1,
                completed_at: None,
                content: AgentMessageBlockContent::UserAction(PendingUserAction {
                    action_id: "approval-1".into(),
                    call_id: "call-1".into(),
                    item_id: Some("tool-1".into()),
                    state,
                    params: UserActionParams::Question(talos_types::QuestionParams {
                        header: "Confirm".into(),
                        question: "Proceed?".into(),
                        options: vec![talos_types::QuestionOption {
                            id: "continue".into(),
                            label: "Continue".into(),
                            description: "Run the task".into(),
                        }],
                    }),
                }),
            }],
        };
        assert_eq!(
            decode_message(encode_message(message.clone()).unwrap()).unwrap(),
            message
        );
    }
}

#[test]
fn external_permission_keeps_native_identity_subjects_and_option_semantics_over_protobuf() {
    use talos_types::{
        ExternalPermissionOption, ExternalPermissionOptionKind as Kind, ExternalPermissionParams,
        ExternalPermissionResponse, ExternalPermissionSubject, UserActionResponse,
    };
    for subject in [
        None,
        Some(ExternalPermissionSubject::ToolCall {
            call_id: "native-call".into(),
            title: Some("Build".into()),
        }),
        Some(ExternalPermissionSubject::Command {
            command: "cargo build".into(),
            cwd: "/workspace".into(),
            tool_call_id: Some("native-call".into()),
            terminal_id: Some("native-terminal".into()),
        }),
        Some(ExternalPermissionSubject::Other {
            kind: "vendor-resource".into(),
        }),
    ] {
        let action = PendingUserAction {
            action_id: "talos-action".into(),
            call_id: "talos-call".into(),
            item_id: None,
            state: UserActionState::Pending,
            params: UserActionParams::ExternalPermission(ExternalPermissionParams {
                title: "Build".into(),
                description: None,
                subject: subject.map(Box::new),
                options: [
                    Kind::AllowOnce,
                    Kind::AllowAlways,
                    Kind::RejectOnce,
                    Kind::RejectAlways,
                    Kind::Unknown,
                ]
                .into_iter()
                .enumerate()
                .map(|(index, kind)| ExternalPermissionOption {
                    id: format!("opaque:{index}"),
                    label: format!("Choice {index}"),
                    kind,
                })
                .collect(),
            }),
        };
        let input = AgentPendingInput::UserAction { action };
        assert_eq!(
            decode_pending_input(encode_pending_input(input.clone())).unwrap(),
            input
        );
    }
    for response in [
        ExternalPermissionResponse::SelectedOption {
            option_id: "opaque:3".into(),
        },
        ExternalPermissionResponse::Cancelled,
    ] {
        let content = AgentUserContent::UserActionResponse {
            action_id: "talos-action".into(),
            response: UserActionResponse::ExternalPermission(response),
        };
        assert_eq!(
            decode_user_content(encode_user_content(content.clone())).unwrap(),
            content
        );
    }
}

#[test]
fn output_references_keep_file_identity_source_and_resource_metadata_over_protobuf() {
    use prost::Message;
    for role in ["user", "assistant", "reasoning"] {
        let values = [
            serde_json::json!({ "type": "attachment", "data": {
                "fileId": "managed-file-1", "mimeType": "application/pdf", "label": "Build report", "role": role,
            } }),
            serde_json::json!({ "type": "resourceReference", "data": {
                "uri": "mcp://docs/build", "mimeType": "text/markdown", "title": "Build notes", "role": role,
            } }),
            serde_json::json!({ "type": "resourceReference", "data": {
                "uri": "mcp://docs/untitled", "mimeType": null, "title": null, "role": role,
            } }),
        ];
        let content = values
            .into_iter()
            .map(|value| serde_json::from_value::<AgentMessageBlockContent>(value).unwrap());
        let message = AgentMessage {
            message_id: "output-message".into(),
            turn_id: "turn-1".into(),
            role: AgentMessageRole::Agent,
            status: AgentMessageStatus::Completed,
            blocks: content
                .enumerate()
                .map(|(index, content)| block(&format!("output-{index}"), content))
                .collect(),
            created_at: 1,
            completed_at: Some(2),
        };
        let bytes = encode_message(message.clone()).unwrap().encode_to_vec();
        let wire = agent_pb::AgentMessage::decode(bytes.as_slice()).unwrap();
        assert_eq!(decode_message(wire).unwrap(), message);
    }
}
