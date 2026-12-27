use super::*;

#[test]
fn primary_rejects_native_execution_even_without_a_preceding_tool_call() {
    use schema::SessionUpdate::*;
    for update in [
        ToolCallUpdate(schema::ToolCallUpdate::new("call")),
        ToolCallContentChunk(schema::ToolCallContentChunk::new(
            "call",
            schema::ToolCallContent::Content(Box::new(schema::Content::new(
                schema::ContentBlock::from("output"),
            ))),
        )),
        TerminalUpdate(schema::TerminalUpdate::new("term")),
        TerminalOutputChunk(schema::TerminalOutputChunk::new("term", "b3V0")),
    ] {
        assert!(validate_primary_update(&update)
            .unwrap_err()
            .is_code(ErrorCode::PermissionDenied));
    }
    validate_primary_update(&AgentMessage(schema::AgentMessage::new("reply"))).unwrap();
}
