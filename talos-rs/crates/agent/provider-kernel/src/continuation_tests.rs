use super::*;

#[test]
fn opaque_reference_round_trips_through_one_typed_private_schema() {
    let expected = KernelProviderContinuation::new(
        &crate::provider::tests::context(
            AgentTurnRef::new("session", "turn"),
            std::path::Path::new("workspace"),
        ),
        Box::default(),
        Box::new(AgentKernelPendingInput {
            action_id: "action-1".into(),
            call_id: "call-1".into(),
            tool_name: "search".into(),
            arguments: serde_json::json!({}),
            params: None,
            sandbox_request_fingerprint: None,
            deferred_inputs: vec![],
            deferred_tool_calls: vec![],
        }),
        "message-1".into(),
        "block-1".into(),
    );

    let decoded = KernelProviderContinuation::decode(&expected.encode().unwrap()).unwrap();

    assert_eq!(decoded.pending.action_id, expected.pending.action_id);
    assert_eq!(decoded.pending.call_id, expected.pending.call_id);
    assert_eq!(decoded.message_id, expected.message_id);
    assert_eq!(decoded.block_id, expected.block_id);
}
