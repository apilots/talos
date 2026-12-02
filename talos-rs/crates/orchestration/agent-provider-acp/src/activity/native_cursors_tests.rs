use super::*;

fn announcement(id: &str) -> CursorUpdate {
    serde_json::from_value(serde_json::json!({"cursorId":id,"anchor":{"type":"user_message","messageId":"message","position":"before"},"capabilities":{"fork":{}}})).unwrap()
}

#[test]
fn native_cursors_preserve_anchor_and_apply_capability_omission_null_and_replacement() {
    let mut cursors = NativeCursors::default();
    cursors.update(&announcement("opaque")).unwrap();
    let unchanged: CursorUpdate =
        serde_json::from_value(serde_json::json!({"cursorId":"opaque"})).unwrap();
    cursors.update(&unchanged).unwrap();
    cursors.require_fork("opaque").unwrap();
    assert_eq!(
        cursors.snapshot(),
        vec![AgentNativeCursor {
            cursor_id: "opaque".into(),
            anchor: AgentNativeCursorAnchor::UserMessage {
                message_id: "message".into(),
                position: AgentNativeCursorPosition::Before
            },
            capabilities: AgentNativeCursorCapabilities { fork: true }
        }]
    );
    for patch in [serde_json::json!(null), serde_json::json!({})] {
        let update: CursorUpdate =
            serde_json::from_value(serde_json::json!({"cursorId":"opaque","capabilities":patch}))
                .unwrap();
        cursors.update(&update).unwrap();
        assert!(cursors.require_fork("opaque").is_err());
    }
    cursors.update(&announcement("opaque")).unwrap();
    cursors.require_fork("opaque").unwrap();
}

#[test]
fn native_cursors_never_invent_missing_anchors_or_accept_reanchoring() {
    let mut cursors = NativeCursors::default();
    assert!(cursors.require_fork("invented").is_err());
    let missing: CursorUpdate =
        serde_json::from_value(serde_json::json!({"cursorId":"opaque","capabilities":{"fork":{}}}))
            .unwrap();
    cursors.update(&missing).unwrap();
    assert!(cursors.snapshot().is_empty());
    assert!(cursors.require_fork("opaque").is_err());
    cursors.update(&announcement("opaque")).unwrap();
    let moved: CursorUpdate = serde_json::from_value(serde_json::json!({"cursorId":"opaque","anchor":{"type":"tool_call","toolCallId":"tool","position":"after"}})).unwrap();
    assert!(cursors.update(&moved).is_err());
    cursors.require_fork("opaque").unwrap();
}

#[test]
fn native_cursors_bound_retention_without_synthesizing_new_positions() {
    let mut cursors = NativeCursors::default();
    for index in 0..MAX_SESSION_ACTIVITY_ENTITIES {
        cursors
            .update(&announcement(&format!("cursor-{index}")))
            .unwrap();
    }
    cursors.update(&announcement("overflow")).unwrap();
    assert_eq!(cursors.snapshot().len(), MAX_SESSION_ACTIVITY_ENTITIES);
    assert_eq!(cursors.snapshot()[0].cursor_id, "cursor-1");
    assert_eq!(cursors.snapshot().last().unwrap().cursor_id, "overflow");
    assert!(cursors.require_fork("cursor-0").is_err());
    cursors.require_fork("overflow").unwrap();
    let evicted_patch: CursorUpdate = serde_json::from_value(
        serde_json::json!({"cursorId":"cursor-0","capabilities":{"fork":{}}}),
    )
    .unwrap();
    cursors.update(&evicted_patch).unwrap();
    assert_eq!(cursors.snapshot().len(), MAX_SESSION_ACTIVITY_ENTITIES);
    assert!(cursors.require_fork("cursor-0").is_err());
    cursors.update(&announcement("overflow")).unwrap();
    assert_eq!(cursors.snapshot().len(), MAX_SESSION_ACTIVITY_ENTITIES);
}
