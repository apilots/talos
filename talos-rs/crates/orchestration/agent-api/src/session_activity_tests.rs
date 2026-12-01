use super::*;

#[test]
fn terminal_bytes_survive_json_without_utf8_conversion() {
    let terminal = AgentSessionTerminal {
        terminal_id: "terminal".into(),
        command: None,
        cwd: None,
        output: vec![0xf0, 0x9f, 0xff, 0],
        output_truncated: false,
        exit_status: Some(AgentTerminalExitStatus {
            exit_code: None,
            signal: None,
        }),
        size: None,
        cancellable: false,
    };
    let encoded = serde_json::to_string(&terminal).unwrap();
    assert_eq!(
        serde_json::from_str::<AgentSessionTerminal>(&encoded).unwrap(),
        terminal
    );
}

#[test]
fn activity_distinguishes_unreported_from_empty_background() {
    let unreported = AgentSessionActivity::default();
    let empty = AgentSessionActivity {
        background: Some(Vec::new()),
        ..Default::default()
    };
    assert_ne!(
        serde_json::to_value(unreported).unwrap(),
        serde_json::to_value(empty).unwrap()
    );
}

#[test]
fn activity_rejects_background_references_without_an_entity() {
    let activity = AgentSessionActivity {
        background: Some(vec![AgentBackgroundWork::Terminal {
            terminal_id: "missing".into(),
        }]),
        ..Default::default()
    };
    assert!(activity
        .validate()
        .unwrap_err()
        .is_code(talos_error::ErrorCode::InvalidRequest));
}

#[test]
fn activity_target_typescript_matches_the_tagged_camel_case_wire_shape() {
    for declaration in [AgentActivityTarget::decl(), AgentBackgroundWork::decl()] {
        assert!(declaration.contains("toolCallId"));
        assert!(declaration.contains("terminalId"));
        assert!(declaration.contains("sessionId"));
        assert!(declaration.contains("\"type\": \"toolCall\""));
    }
    assert_eq!(
        serde_json::to_value(AgentActivityTarget::ToolCall {
            scope: AgentActivityScope::Root,
            tool_call_id: "tool".into()
        })
        .unwrap(),
        serde_json::json!({ "type": "toolCall", "scope": { "type": "root" }, "toolCallId": "tool" })
    );
}

#[test]
fn native_root_foreground_cancellation_has_a_distinct_unscoped_wire_target() {
    let wire = serde_json::json!({ "type": "foreground" });
    assert_eq!(
        serde_json::to_value(AgentActivityTarget::Foreground).unwrap(),
        wire
    );
    assert_eq!(
        serde_json::from_value::<AgentActivityTarget>(wire).unwrap(),
        AgentActivityTarget::Foreground
    );
    assert!(AgentActivityTarget::decl().contains("\"type\": \"foreground\""));
}

fn child(session_id: &str, parent: Option<&str>) -> AgentSessionChild {
    AgentSessionChild {
        messages_truncated: false,
        presentation: Default::default(),
        session_id: session_id.into(),
        parent_session_id: parent.map(str::to_owned),
        title: None,
        messages: Vec::new(),
        tools: Vec::new(),
        terminals: Vec::new(),
        background: None,
        foreground: AgentForegroundState::Unknown,
        background_running: None,
        cancellable: false,
    }
}

#[test]
fn native_child_associations_reject_cycles_and_unknown_parents() {
    for children in [
        vec![child("child", Some("unknown"))],
        vec![
            child("child", Some("grandchild")),
            child("grandchild", Some("child")),
        ],
    ] {
        let activity = AgentSessionActivity {
            children,
            ..Default::default()
        };
        assert!(activity
            .validate()
            .unwrap_err()
            .is_code(talos_error::ErrorCode::InvalidRequest));
    }
}

#[test]
fn child_messages_remain_distinct_by_kind_after_an_authoritative_clear() {
    let mut child = child("child", None);
    child.messages = vec![
        AgentSessionMessage {
            truncated: false,
            message_id: "shared".into(),
            kind: AgentSessionMessageKind::Assistant,
            blocks: Vec::new(),
        },
        AgentSessionMessage {
            truncated: false,
            message_id: "shared".into(),
            kind: AgentSessionMessageKind::Reasoning,
            blocks: Vec::new(),
        },
    ];
    AgentSessionActivity {
        children: vec![child],
        ..Default::default()
    }
    .validate()
    .unwrap();
}

#[test]
fn a_retained_snapshot_without_connection_evidence_remains_unknown() {
    let mut value = serde_json::to_value(AgentSessionActivity::default()).unwrap();
    value.as_object_mut().unwrap().remove("connection");
    assert_eq!(
        serde_json::from_value::<AgentSessionActivity>(value)
            .unwrap()
            .connection,
        crate::AgentSessionConnectionState::Unknown
    );
}

#[test]
fn terminal_exit_code_preserves_the_complete_signed_range_in_json() {
    let expected = AgentTerminalExitStatus {
        exit_code: Some(i64::MIN),
        signal: None,
    };
    let value = serde_json::to_value(&expected).unwrap();
    assert_eq!(value["exitCode"], "-9223372036854775808");
    assert_eq!(
        serde_json::from_value::<AgentTerminalExitStatus>(value).unwrap(),
        expected
    );
}
