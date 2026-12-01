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
fn external_form_all_primitive_constraints_survive_protobuf() {
    use talos_types::*;
    let choice = ExternalFormChoice {
        value: "one".into(),
        title: Some("One".into()),
        description: Some("First choice".into()),
    };
    let kinds = [
        ExternalFormFieldKind::String {
            default: Some("one".into()),
            min_length: Some(1),
            max_length: Some(8),
            format: None,
            enum_values: Some(vec!["one".into()]),
            one_of: None,
        },
        ExternalFormFieldKind::String {
            default: Some("one".into()),
            min_length: Some(1),
            max_length: Some(8),
            format: None,
            enum_values: None,
            one_of: Some(vec![choice.clone()]),
        },
        ExternalFormFieldKind::Number {
            default: Some(serde_json::Number::from_f64(1.25).unwrap()),
            minimum: Some(1.into()),
            maximum: Some(2.into()),
        },
        ExternalFormFieldKind::Integer {
            default: Some(9_007_199_254_740_993),
            minimum: Some(9_007_199_254_740_992),
            maximum: Some(9_007_199_254_740_994),
        },
        ExternalFormFieldKind::Boolean {
            default: Some(false),
        },
        ExternalFormFieldKind::MultiSelect {
            default: Some(vec!["one".into()]),
            min_items: Some(1),
            max_items: Some(2),
            options: vec![choice],
        },
    ];
    let form = ExternalFormParams {
        message: "Review all settings".into(),
        title: Some("Settings".into()),
        description: Some("Primitive controls".into()),
        scope: ExternalInteractionScope::Session {
            session_id: "child-session".into(),
            tool_call_id: Some("tool-4".into()),
        },
        fields: kinds
            .into_iter()
            .enumerate()
            .map(|(index, kind)| ExternalFormField {
                name: format!("field-{index}"),
                title: Some(format!("Field {index}")),
                description: Some("Review value".into()),
                required: true,
                kind,
            })
            .collect(),
    };
    let pending = AgentPendingInput::UserAction {
        action: PendingUserAction {
            external_scope: None,
            action_id: "form-1".into(),
            call_id: "tool-4".into(),
            item_id: None,
            state: UserActionState::Pending,
            params: UserActionParams::ExternalForm(form),
        },
    };
    assert_eq!(
        decode_pending_input(encode_pending_input(pending.clone())).unwrap(),
        pending
    );
}

#[test]
fn external_elicitation_responses_preserve_typed_values_and_decisions() {
    use talos_types::*;
    let content = std::collections::BTreeMap::from([
        ("string".into(), ExternalFormValue::String("value".into())),
        (
            "number".into(),
            ExternalFormValue::Number(serde_json::Number::from_f64(1.25).unwrap()),
        ),
        (
            "integer".into(),
            ExternalFormValue::Integer(9_007_199_254_740_993),
        ),
        ("boolean".into(), ExternalFormValue::Boolean(false)),
        (
            "multiple".into(),
            ExternalFormValue::MultiSelect(vec!["one".into(), "two".into()]),
        ),
    ]);
    for response in [
        UserActionResponse::ExternalForm(ExternalFormResponse::Accept { content }),
        UserActionResponse::ExternalForm(ExternalFormResponse::Decline),
        UserActionResponse::ExternalForm(ExternalFormResponse::Cancelled),
        UserActionResponse::ExternalUrl(ExternalUrlResponse::Accept),
        UserActionResponse::ExternalUrl(ExternalUrlResponse::Decline),
        UserActionResponse::ExternalUrl(ExternalUrlResponse::Cancelled),
    ] {
        let input = AgentUserContent::UserActionResponse {
            action_id: "elicitation-1".into(),
            response,
        };
        assert_eq!(
            decode_user_content(encode_user_content(input.clone())).unwrap(),
            input
        );
    }
}

#[test]
fn external_url_preserves_completion_identity_and_opaque_operation_scope() {
    let pending = AgentPendingInput::UserAction {
        action: PendingUserAction {
            external_scope: None,
            action_id: "url-action".into(),
            call_id: "url-action".into(),
            item_id: None,
            state: UserActionState::Pending,
            params: UserActionParams::ExternalUrl(talos_types::ExternalUrlParams {
                message: "Authenticate".into(),
                url: "https://example.com/oauth".into(),
                elicitation_id: "url-elicitation".into(),
                scope: talos_types::ExternalInteractionScope::Operation {
                    operation_id: "operation-opaque".into(),
                },
            }),
        },
    };
    assert_eq!(
        decode_pending_input(encode_pending_input(pending.clone())).unwrap(),
        pending
    );
}

#[test]
fn external_permission_scope_and_option_semantics_survive_protobuf() {
    use talos_types::{
        ExternalPermissionOption, ExternalPermissionOptionKind as Kind, ExternalPermissionParams,
        ExternalPermissionSubject,
    };
    for subject in [
        Some(ExternalPermissionSubject::ToolCall {
            call_id: "call-3".into(),
            title: Some("Run tool".into()),
        }),
        Some(ExternalPermissionSubject::Command {
            command: "cargo check".into(),
            cwd: "/workspace".into(),
            tool_call_id: Some("call-3".into()),
            terminal_id: Some("terminal-3".into()),
        }),
        Some(ExternalPermissionSubject::Other {
            kind: "_vendor_scope".into(),
        }),
        None,
    ] {
        let pending = AgentPendingInput::UserAction {
            action: PendingUserAction {
                external_scope: None,
                action_id: "permission-3".into(),
                call_id: "call-3".into(),
                item_id: None,
                state: UserActionState::Pending,
                params: UserActionParams::ExternalPermission(ExternalPermissionParams {
                    scope: talos_types::ExternalInteractionScope::Session {
                        session_id: "vendor-session".into(),
                        tool_call_id: Some("call-3".into()),
                    },
                    title: "Approve operation".into(),
                    description: Some("Review its scope".into()),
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
                        id: format!("option-{index}"),
                        label: format!("Option {index}"),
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
}

#[test]
fn external_permission_selection_and_cancellation_survive_protobuf() {
    for response in [
        talos_types::ExternalPermissionResponse::SelectedOption {
            option_id: "allow-3".into(),
        },
        talos_types::ExternalPermissionResponse::Cancelled,
    ] {
        let content = AgentUserContent::UserActionResponse {
            action_id: "permission-3".into(),
            response: talos_types::UserActionResponse::ExternalPermission(response),
        };
        assert_eq!(
            decode_user_content(encode_user_content(content.clone())).unwrap(),
            content
        );
    }
}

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
                external_scope: None,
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
fn authoritative_text_snapshots_survive_protobuf_including_empty_replacements() {
    use prost::Message;
    for text in ["corrected text", ""] {
        let event = AgentEvent {
            identity: AgentTurnRef::new("session-1", "turn-1"),
            sequence: 4,
            occurred_at: 100,
            payload: AgentEventPayload::MessageBlockDelta(
                talos_agent_api::AgentMessageBlockDelta {
                    message_id: "message-1".into(),
                    block_id: "block-1".into(),
                    delta: talos_agent_api::AgentMessageBlockDeltaContent::TextSnapshot(
                        text.into(),
                    ),
                },
            ),
        };
        let bytes = encode_event(event.clone()).unwrap().encode_to_vec();
        let decoded = agent_pb::AgentEvent::decode(bytes.as_slice()).unwrap();
        assert_eq!(decode_event(decoded).unwrap(), event);
    }
}

#[test]
fn rich_output_blocks_and_tool_file_references_survive_typed_protobuf() {
    use prost::Message;
    use talos_agent_api::{AgentAttachment, AgentAttachmentRole, AgentResourceReference};
    for role in [
        AgentAttachmentRole::User,
        AgentAttachmentRole::Assistant,
        AgentAttachmentRole::Reasoning,
    ] {
        for content in [
            AgentMessageBlockContent::Attachment(AgentAttachment {
                file_id: "managed-file".into(),
                mime_type: "audio/wav".into(),
                label: "Recording".into(),
                role,
            }),
            AgentMessageBlockContent::ResourceReference(AgentResourceReference {
                uri: "resource://document/42".into(),
                mime_type: Some("text/plain".into()),
                title: Some("Retained resource".into()),
                role,
            }),
        ] {
            let expected = block("output", content);
            let bytes = encode_block(expected.clone()).unwrap().encode_to_vec();
            assert_eq!(
                decode_block(agent_pb::MessageBlock::decode(bytes.as_slice()).unwrap()).unwrap(),
                expected
            );
        }
    }
    for item in [
        TalosContentItem::File {
            file_id: "managed-file".into(),
            mime_type: "application/octet-stream".into(),
            label: "Data".into(),
        },
        TalosContentItem::ExternalResourceRef {
            uri: "resource://document/42".into(),
            mime_type: Some("text/plain".into()),
            title: Some("Document".into()),
        },
    ] {
        assert_eq!(
            decode_tool_content(encode_tool_content(item.clone()).unwrap()).unwrap(),
            item
        );
    }
}

#[test]
fn local_action_external_scope_remains_nullable_and_remote_scope_survives_protobuf() {
    let action = PendingUserAction {
        external_scope: Some(Box::new(talos_types::ExternalInteractionScope::Session {
            session_id: "native-child".into(),
            tool_call_id: Some("native-call".into()),
        })),
        action_id: "native-approval".into(),
        call_id: "native-call".into(),
        item_id: None,
        state: UserActionState::Pending,
        params: UserActionParams::DynamicToolResult(talos_types::DynamicToolResultParams {
            tool_name: "Host tool".into(),
        }),
    };
    assert_eq!(
        decode_action(encode_action(action.clone())).unwrap(),
        action
    );
    let local = PendingUserAction {
        external_scope: None,
        ..action
    };
    assert_eq!(
        serde_json::to_value(local).unwrap()["externalScope"],
        serde_json::Value::Null
    );
}
