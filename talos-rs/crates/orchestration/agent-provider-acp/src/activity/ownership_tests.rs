use super::*;

fn observe(ownership: &mut Ownership, session: &str, update: SessionUpdate) {
    ownership
        .observe(&UpdateSessionNotification::new(session, update), "root")
        .unwrap();
}

fn announce_tool(ownership: &mut Ownership, session: &str, id: &str) {
    observe(
        ownership,
        session,
        SessionUpdate::ToolCallUpdate(ToolCallUpdate::new(id)),
    );
}

#[test]
fn a_background_tool_cannot_acquire_a_later_turns_resource_loan() {
    let mut ownership = Ownership::default();
    ownership.begin_turn("turn-a");
    announce_tool(&mut ownership, "root", "old");
    ownership
        .require_tool_context("root", "root", Some("old"), "turn-a")
        .unwrap();
    ownership.end_turn();
    ownership.begin_turn("turn-b");
    // A later patch cannot rebind a retained or presentation-evicted identity.
    announce_tool(&mut ownership, "root", "old");
    assert!(ownership
        .require_tool_context("root", "root", Some("old"), "turn-b")
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    announce_tool(&mut ownership, "root", "new");
    ownership
        .require_tool_context("root", "root", Some("new"), "turn-b")
        .unwrap();
    ownership
        .require_tool_context("root", "root", None, "turn-b")
        .unwrap();
}

#[test]
fn content_chunks_do_not_announce_or_rebind_a_tool_for_resource_access() {
    let mut ownership = Ownership::default();
    ownership.begin_turn("turn-a");
    let chunk = UpdateSessionNotification::new(
        "root",
        SessionUpdate::ToolCallContentChunk(ToolCallContentChunk::new(
            "old",
            ContentBlock::Text(TextContent::new("result")),
        )),
    );
    ownership.observe(&chunk, "root").unwrap();
    assert!(!ownership.should_forward(&chunk, "root"));
    assert!(ownership
        .require_tool_context("root", "root", Some("old"), "turn-a")
        .is_err());
    ownership.end_turn();
    ownership.begin_turn("turn-b");
    announce_tool(&mut ownership, "root", "old");
    assert!(ownership
        .require_tool_context("root", "root", Some("old"), "turn-b")
        .is_err());
}

#[test]
fn new_tools_and_descendants_inherit_the_original_childs_turn() {
    let mut ownership = Ownership::default();
    ownership.begin_turn("turn-a");
    observe(
        &mut ownership,
        "root",
        SessionUpdate::SubagentUpdate(SubagentUpdate::new("old-child")),
    );
    ownership.end_turn();
    ownership.begin_turn("turn-b");
    observe(
        &mut ownership,
        "old-child",
        SessionUpdate::SubagentUpdate(SubagentUpdate::new("late-descendant")),
    );
    for session in ["old-child", "late-descendant"] {
        announce_tool(&mut ownership, session, "same-tool-id");
        for tool in [None, Some("same-tool-id")] {
            assert!(ownership
                .require_tool_context("root", session, tool, "turn-b")
                .is_err());
        }
    }
    observe(
        &mut ownership,
        "root",
        SessionUpdate::SubagentUpdate(SubagentUpdate::new("new-child")),
    );
    announce_tool(&mut ownership, "new-child", "same-tool-id");
    ownership
        .require_tool_context("root", "new-child", Some("same-tool-id"), "turn-b")
        .unwrap();
    assert!(ownership
        .require_tool_context("root", "new-child", Some("unannounced"), "turn-b")
        .is_err());
}

#[test]
fn replayed_entities_never_become_owned_by_the_next_prompt() {
    let mut ownership = Ownership::default();
    ownership.begin_turn("turn-b");
    ownership.begin_replay();
    announce_tool(&mut ownership, "root", "history");
    observe(
        &mut ownership,
        "root",
        SessionUpdate::SubagentUpdate(SubagentUpdate::new("history-child")),
    );
    observe(
        &mut ownership,
        "root",
        SessionUpdate::ReplayComplete(ReplayComplete::new()),
    );
    ownership.begin_turn("turn-b");
    announce_tool(&mut ownership, "root", "history");
    announce_tool(&mut ownership, "history-child", "late-tool");
    assert!(ownership
        .require_tool_context("root", "root", Some("history"), "turn-b")
        .is_err());
    assert!(ownership
        .require_tool_context("root", "history-child", Some("late-tool"), "turn-b")
        .is_err());
}

#[test]
fn canonical_messages_keep_first_turn_ownership_and_independent_kinds() {
    let mut ownership = Ownership::default();
    ownership.begin_turn("turn-a");
    let old = UpdateSessionNotification::new(
        "root",
        SessionUpdate::AgentMessage(AgentMessage::new("same-id")),
    );
    ownership.observe(&old, "root").unwrap();
    assert!(ownership.should_forward(&old, "root"));
    ownership.end_turn();
    ownership.begin_turn("turn-b");
    ownership.observe(&old, "root").unwrap();
    assert!(!ownership.should_forward(&old, "root"));
    let thought = UpdateSessionNotification::new(
        "root",
        SessionUpdate::AgentThought(AgentThought::new("same-id")),
    );
    ownership.observe(&thought, "root").unwrap();
    assert!(ownership.should_forward(&thought, "root"));
    let idle = UpdateSessionNotification::new(
        "root",
        SessionUpdate::StateUpdate(StateUpdate::Idle(IdleStateUpdate::new())),
    );
    ownership.observe(&idle, "root").unwrap();
    assert!(ownership.should_forward(&idle, "root"));
    assert!(!ownership.should_forward(&thought, "root"));
    assert!(ownership
        .require_tool_context("root", "root", None, "turn-b")
        .is_err());
}

#[test]
fn exhausting_the_lifetime_budget_fails_without_rebinding_known_identities() {
    let mut ownership = Ownership::default();
    ownership.begin_turn("turn-a");
    announce_tool(&mut ownership, "root", "retained");
    ownership.identity_bytes = MAX_IDENTITY_BYTES;
    announce_tool(&mut ownership, "root", "retained");
    assert!(ownership
        .observe(
            &UpdateSessionNotification::new(
                "root",
                SessionUpdate::ToolCallUpdate(ToolCallUpdate::new("overflow")),
            ),
            "root",
        )
        .unwrap_err()
        .is_code(ErrorCode::ProviderUnavailable));
    ownership
        .require_tool_context("root", "root", Some("retained"), "turn-a")
        .unwrap();
}
