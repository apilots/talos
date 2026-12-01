use super::*;
use talos_agent_api::{
    AgentAssistantText, AgentMessageBlockContent, AgentReasoning, AgentSessionMessage,
    AgentSessionMessageKind, AgentToolResult,
};

fn event() -> AgentSessionActivityEvent {
    AgentSessionActivityEvent {
        cursor: AgentSessionActivityCursor {
            session_id: "session".into(),
            generation: 3,
            offset: 91,
        },
        occurred_at: 1_800_000_000,
        activity: AgentSessionActivity {
            messages_truncated: false,
            messages: Vec::new(),
            connection: talos_agent_api::AgentSessionConnectionState::Connected,
            presentation: Default::default(),
            pending_actions: vec![talos_types::PendingUserAction {
                external_scope: Some(Box::new(talos_types::ExternalInteractionScope::Session {
                    session_id: "child".into(),
                    tool_call_id: Some("child-tool".into()),
                })),
                action_id: "approval".into(),
                call_id: "child-tool".into(),
                item_id: Some("child-item".into()),
                state: talos_types::UserActionState::Pending,
                params: talos_types::UserActionParams::ExternalPermission(
                    talos_types::ExternalPermissionParams {
                        scope: talos_types::ExternalInteractionScope::Session {
                            session_id: "child".into(),
                            tool_call_id: Some("child-tool".into()),
                        },
                        title: "Run child command".into(),
                        description: Some("A child Agent needs approval.".into()),
                        subject: Some(Box::new(talos_types::ExternalPermissionSubject::Command {
                            command: "watch".into(),
                            cwd: "/workspace/child".into(),
                            tool_call_id: Some("child-tool".into()),
                            terminal_id: Some("child-terminal".into()),
                        })),
                        options: vec![talos_types::ExternalPermissionOption {
                            id: "allow".into(),
                            label: "Allow once".into(),
                            kind: talos_types::ExternalPermissionOptionKind::AllowOnce,
                        }],
                    },
                ),
            }],
            foreground: AgentForegroundState::Idle,
            background: Some(vec![
                AgentBackgroundWork::ToolCall {
                    tool_call_id: "tool".into(),
                },
                AgentBackgroundWork::Terminal {
                    terminal_id: "terminal".into(),
                },
                AgentBackgroundWork::Child {
                    session_id: "child".into(),
                },
                AgentBackgroundWork::Other {
                    kind: "_watcher".into(),
                },
            ]),
            tools: vec![AgentSessionTool {
                references: Vec::new(),
                locations: Vec::new(),
                tool_call_id: "tool".into(),
                title: Some("Watcher".into()),
                status: AgentSessionToolStatus::Paused,
                cancellable: true,
                arguments: Some(talos_types::ToolArguments::new(
                    serde_json::json!({ "path": "/workspace/code.rs", "large": 18446744073709551615_u64 }),
                )),
                result: Some(AgentToolResult {
                    metrics: Some(talos_types::ToolExecutionMetrics {
                        queued_at_ms: Some(10),
                        started_at_ms: Some(12),
                        finished_at_ms: Some(24),
                        queue_duration_ms: Some(2.0),
                        execution_duration_ms: Some(12.0),
                    }),
                    call_id: "tool".into(),
                    tool_name: "Watcher".into(),
                    content: vec![
                        talos_types::TalosContentItem::Text {
                            text: "Background result".into(),
                        },
                        talos_types::TalosContentItem::Diff {
                            files: vec![talos_types::talos::TalosToolFileDiff {
                                path: "code.rs".into(),
                                operation: None,
                                old_path: Some("old.rs".into()),
                                hunks: Vec::new(),
                                truncated: false,
                            }],
                        },
                    ],
                    is_error: false,
                }),
            }],
            terminals: vec![AgentSessionTerminal {
                terminal_id: "terminal".into(),
                command: Some("watch".into()),
                cwd: Some("/workspace".into()),
                output: vec![0xf0, 0x9f, 0xff, 0x00, 0x1b],
                output_truncated: true,
                exit_status: Some(AgentTerminalExitStatus {
                    exit_code: Some(-2_147_483_648),
                    signal: Some("SIGTERM".into()),
                }),
                size: Some(AgentTerminalSize {
                    columns: 120,
                    rows: 40,
                }),
                cancellable: false,
            }],
            children: vec![AgentSessionChild {
                messages_truncated: false,
                presentation: Default::default(),
                parent_session_id: None,
                messages: Vec::new(),
                tools: Vec::new(),
                terminals: Vec::new(),
                background: None,
                session_id: "child".into(),
                title: Some("Investigation".into()),
                foreground: AgentForegroundState::Running,
                background_running: Some(false),
                cancellable: true,
            }],
        },
    }
}

#[test]
fn complete_activity_survives_typed_protobuf_roundtrip() {
    let expected = event();
    let bytes = encode_event(expected.clone()).unwrap().encode_to_vec();
    let wire = pb::AgentSessionActivityEvent::decode(bytes.as_slice()).unwrap();
    assert_eq!(decode_event(wire).unwrap(), expected);
}

#[test]
fn unreported_and_empty_background_are_distinct_after_roundtrip() {
    for background in [None, Some(Vec::new())] {
        let mut expected = event();
        expected.activity.background = background;
        assert_eq!(
            decode_event(encode_event(expected.clone()).unwrap()).unwrap(),
            expected
        );
    }
}

#[test]
fn all_foreground_and_tool_status_values_survive_roundtrip() {
    for foreground in [
        AgentForegroundState::Running,
        AgentForegroundState::Idle,
        AgentForegroundState::RequiresAction,
        AgentForegroundState::Unknown,
    ] {
        for status in [
            AgentSessionToolStatus::Pending,
            AgentSessionToolStatus::Running,
            AgentSessionToolStatus::Paused,
            AgentSessionToolStatus::Completed,
            AgentSessionToolStatus::Failed,
            AgentSessionToolStatus::Cancelled,
        ] {
            let mut expected = event();
            expected.activity.foreground = foreground;
            expected.activity.tools[0].status = status;
            assert_eq!(
                decode_event(encode_event(expected.clone()).unwrap()).unwrap(),
                expected
            );
        }
    }
}

#[test]
fn each_cancellation_target_survives_roundtrip() {
    for expected in [
        AgentActivityTarget::Foreground,
        AgentActivityTarget::ToolCall {
            scope: talos_agent_api::AgentActivityScope::Root,
            tool_call_id: "tool".into(),
        },
        AgentActivityTarget::Terminal {
            scope: talos_agent_api::AgentActivityScope::Root,
            terminal_id: "terminal".into(),
        },
        AgentActivityTarget::ToolCall {
            scope: AgentActivityScope::Child {
                session_id: "child".into(),
            },
            tool_call_id: "tool".into(),
        },
        AgentActivityTarget::Terminal {
            scope: AgentActivityScope::Child {
                session_id: "child".into(),
            },
            terminal_id: "terminal".into(),
        },
        AgentActivityTarget::Child {
            session_id: "child".into(),
        },
    ] {
        let bytes = encode_target(expected.clone()).encode_to_vec();
        assert_eq!(
            decode_target(pb::AgentActivityTarget::decode(bytes.as_slice()).unwrap()).unwrap(),
            expected
        );
    }
}

#[test]
fn foreground_cancellation_target_rejects_a_child_or_root_entity_scope() {
    for scope in [
        AgentActivityScope::Root,
        AgentActivityScope::Child {
            session_id: "child".into(),
        },
    ] {
        let mut wire = encode_target(AgentActivityTarget::Foreground);
        wire.scope = Some(encode_scope(scope));
        assert!(decode_target(wire)
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
}

#[test]
fn malformed_foreground_and_missing_target_fail_explicitly() {
    let mut wire = encode_event(event()).unwrap();
    wire.activity.as_mut().unwrap().foreground = 99;
    assert!(decode_event(wire)
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    assert!(decode_target(pb::AgentActivityTarget {
        entity: None,
        scope: None
    })
    .unwrap_err()
    .is_code(ErrorCode::InvalidRequest));
}

#[test]
fn exited_without_code_or_signal_survives_roundtrip() {
    let mut expected = event();
    expected.activity.terminals[0].exit_status = Some(AgentTerminalExitStatus {
        exit_code: None,
        signal: None,
    });
    expected.activity.children[0].background_running = None;
    assert_eq!(
        decode_event(encode_event(expected.clone()).unwrap()).unwrap(),
        expected
    );
}

#[test]
fn session_response_request_preserves_the_exact_action_and_typed_choice() {
    let expected = talos_types::UserActionResponse::ExternalPermission(
        talos_types::ExternalPermissionResponse::SelectedOption {
            option_id: "allow-child".into(),
        },
    );
    let request = pb::RespondSessionActivityRequest {
        auth: Some(pb::NodeAuth {
            node_id: "worker".into(),
            token: "lease".into(),
        }),
        params: Some(pb::SessionContext {
            agent_id: "agent".into(),
            session_id: "parent-session".into(),
            workspace_id: "workspace".into(),
            user_id: "user".into(),
        }),
        caller: None,
        generation: 3,
        action_id: "child-approval".into(),
        response: Some(crate::harness_pb::encode_action_response(expected.clone())),
    };
    let bytes = request.clone().encode_to_vec();
    let decoded = pb::RespondSessionActivityRequest::decode(bytes.as_slice()).unwrap();
    assert_eq!(decoded, request);
    assert_eq!(
        crate::harness_pb::decode_action_response(decoded.response).unwrap(),
        expected
    );
}

#[test]
fn child_content_and_nested_namespaces_survive_the_activity_roundtrip() {
    let mut expected = event();
    let child = &mut expected.activity.children[0];
    child.messages = vec![
        AgentSessionMessage {
            truncated: false,
            message_id: "shared-id".into(),
            kind: AgentSessionMessageKind::User,
            blocks: vec![AgentMessageBlockContent::UserContent(
                talos_types::AgentUserContent::Text {
                    text: "Investigate".into(),
                },
            )],
        },
        AgentSessionMessage {
            truncated: false,
            message_id: "shared-id".into(),
            kind: AgentSessionMessageKind::Assistant,
            blocks: vec![AgentMessageBlockContent::AssistantText(
                AgentAssistantText {
                    phase: talos_agent_api::AgentAssistantTextPhase::Commentary,
                    text: "Child answer".into(),
                },
            )],
        },
        AgentSessionMessage {
            truncated: false,
            message_id: "thought".into(),
            kind: AgentSessionMessageKind::Reasoning,
            blocks: vec![AgentMessageBlockContent::Reasoning(AgentReasoning {
                text: "Child thought".into(),
            })],
        },
    ];
    child.tools = expected.activity.tools.clone();
    child.terminals = expected.activity.terminals.clone();
    child.background = Some(vec![AgentBackgroundWork::Child {
        session_id: "grandchild".into(),
    }]);
    child.background_running = Some(true);
    expected.activity.children.push(AgentSessionChild {
        messages_truncated: false,
        presentation: Default::default(),
        session_id: "grandchild".into(),
        parent_session_id: Some("child".into()),
        title: None,
        messages: Vec::new(),
        tools: Vec::new(),
        terminals: Vec::new(),
        background: Some(Vec::new()),
        foreground: AgentForegroundState::Idle,
        background_running: Some(false),
        cancellable: false,
    });
    let bytes = encode_event(expected.clone()).unwrap().encode_to_vec();
    assert_eq!(
        decode_event(pb::AgentSessionActivityEvent::decode(bytes.as_slice()).unwrap()).unwrap(),
        expected
    );
}

#[test]
fn presentation_preserves_plans_vendor_cost_full_width_usage_notices_and_compaction() {
    use talos_agent_api::{
        AgentExternalTokenUsage, AgentSessionCompaction, AgentSessionCompactionStatus,
        AgentSessionCost, AgentSessionNotice, AgentSessionNoticeSeverity, AgentSessionPlan,
        AgentSessionPlanContent, AgentSessionPlanEntry, AgentSessionPlanPriority,
        AgentSessionPlanStatus, AgentSessionPresentation, AgentSessionUsage,
    };
    let mut expected = event();
    expected.activity.presentation = AgentSessionPresentation {
        plans: vec![
            AgentSessionPlan {
                plan_id: "items".into(),
                content: AgentSessionPlanContent::Items(vec![AgentSessionPlanEntry {
                    content: "Investigate".into(),
                    priority: AgentSessionPlanPriority::Other("urgent".into()),
                    status: AgentSessionPlanStatus::Running,
                }]),
            },
            AgentSessionPlan {
                plan_id: "markdown".into(),
                content: AgentSessionPlanContent::Markdown("- Explain the outcome".into()),
            },
        ],
        usage: Some(AgentSessionUsage {
            used: Some(u64::MAX - 1),
            size: Some(u64::MAX),
            cost: Some(AgentSessionCost {
                amount: 0.045_000_000_000_000_01,
                currency: "credits".into(),
            }),
            tokens: Some(AgentExternalTokenUsage {
                total_tokens: Some(u64::MAX),
                input_tokens: Some(u64::MAX - 1),
                output_tokens: Some(1),
                thought_tokens: None,
                cached_read_tokens: Some(0),
                cached_write_tokens: Some(4),
            }),
        }),
        notices: vec![AgentSessionNotice {
            severity: AgentSessionNoticeSeverity::Warning,
            title: "Watch still running".into(),
            description: Some("Foreground already ended.".into()),
        }],
        compactions: vec![AgentSessionCompaction {
            compaction_id: "compact".into(),
            status: AgentSessionCompactionStatus::Failed,
            summary: vec![talos_types::TalosContentItem::Text {
                text: "Retained summary".into(),
            }],
            error: Some("Agent could not compact this context.".into()),
        }],
    };
    expected.activity.children[0].presentation = expected.activity.presentation.clone();
    let bytes = encode_event(expected.clone()).unwrap().encode_to_vec();
    let decoded =
        decode_event(pb::AgentSessionActivityEvent::decode(bytes.as_slice()).unwrap()).unwrap();
    assert_eq!(decoded, expected);
    assert_eq!(
        decoded
            .activity
            .presentation
            .usage
            .unwrap()
            .cost
            .unwrap()
            .amount
            .to_bits(),
        0.045_000_000_000_000_01_f64.to_bits()
    );
}

#[test]
fn root_rich_snapshots_preserve_attribution_links_locations_and_truncation_flags() {
    let mut expected = event();
    expected.activity.messages_truncated = true;
    expected.activity.messages.push(AgentSessionMessage {
        message_id: "root-output".into(),
        kind: AgentSessionMessageKind::Assistant,
        truncated: true,
        blocks: vec![
            AgentMessageBlockContent::Attachment(talos_agent_api::AgentAttachment {
                file_id: "managed-output".into(),
                mime_type: "image/png".into(),
                label: "Diagram".into(),
                role: talos_agent_api::AgentAttachmentRole::Assistant,
            }),
            AgentMessageBlockContent::ResourceReference(talos_agent_api::AgentResourceReference {
                uri: "resource://workspace/report".into(),
                mime_type: Some("text/plain".into()),
                title: None,
                role: talos_agent_api::AgentAttachmentRole::Assistant,
            }),
        ],
    });
    expected.activity.tools[0].references = vec![
        talos_agent_api::AgentToolReference::Terminal {
            terminal_id: "terminal".into(),
        },
        talos_agent_api::AgentToolReference::Child {
            session_id: "child".into(),
        },
    ];
    expected.activity.tools[0].locations = vec![talos_agent_api::AgentToolLocation {
        path: "/workspace/code.rs".into(),
        line: Some(42),
    }];
    let bytes = encode_event(expected.clone()).unwrap().encode_to_vec();
    assert_eq!(
        decode_event(pb::AgentSessionActivityEvent::decode(bytes.as_slice()).unwrap()).unwrap(),
        expected
    );
}
