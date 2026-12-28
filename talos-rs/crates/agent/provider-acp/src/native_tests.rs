use super::*;

fn fork_caps() -> MaybeUndefined<schema::CursorCapabilities> {
    MaybeUndefined::Value(
        schema::CursorCapabilities::new().fork(schema::CursorForkCapabilities::default()),
    )
}

fn after_agent(cursor: &str, message: &str) -> SessionUpdate {
    SessionUpdate::CursorUpdate(
        schema::CursorUpdate::new(cursor)
            .anchor(schema::CursorAnchor::AgentMessage(
                schema::CursorMessageAnchor::new(message, schema::CursorAnchorPosition::After),
            ))
            .capabilities(fork_caps()),
    )
}

fn before_user(cursor: &str, message: &str) -> SessionUpdate {
    SessionUpdate::CursorUpdate(
        schema::CursorUpdate::new(cursor)
            .anchor(schema::CursorAnchor::UserMessage(
                schema::CursorMessageAnchor::new(message, schema::CursorAnchorPosition::Before),
            ))
            .capabilities(fork_caps()),
    )
}

fn resolve_stream(target: &str, updates: &[SessionUpdate]) -> Option<schema::CursorId> {
    let mut resolver = ForkCursorResolver::new(target);
    for update in updates {
        resolver.observe(update);
    }
    resolver.resolve()
}

#[test]
fn resolves_direct_after_agent_message_anchor() {
    let resolved = resolve_stream(
        "m1",
        &[
            SessionUpdate::UserMessage(schema::UserMessage::new("u1")),
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
            after_agent("cur-m1", "m1"),
            SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m2")),
            after_agent("cur-m2", "m2"),
        ],
    );
    assert_eq!(resolved, Some(schema::CursorId::new("cur-m1")));
}

#[test]
fn resolves_before_user_anchor_in_both_cursor_orderings_and_across_chunks() {
    // Cursor emitted before U2, with chunked M1 and U2, plus non-intervening Idle/Usage updates.
    let before_order = resolve_stream(
        "m1",
        &[
            SessionUpdate::UserMessageChunk(schema::ContentChunk::new("hi".into(), "u1")),
            SessionUpdate::AgentMessageChunk(schema::ContentChunk::new("part1".into(), "m1")),
            SessionUpdate::AgentMessageChunk(schema::ContentChunk::new("part2".into(), "m1")),
            SessionUpdate::StateUpdate(schema::StateUpdate::Idle(schema::IdleStateUpdate::new())),
            SessionUpdate::UsageUpdate(schema::UsageUpdate::new()),
            before_user("cur-u2", "u2"),
            SessionUpdate::UserMessageChunk(schema::ContentChunk::new("next".into(), "u2")),
            SessionUpdate::UserMessageChunk(schema::ContentChunk::new(" turn".into(), "u2")),
            SessionUpdate::AgentThought(schema::AgentThought::new("t2")),
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m2")),
        ],
    );
    assert_eq!(before_order, Some(schema::CursorId::new("cur-u2")));

    // Cursor emitted after U2.
    let after_order = resolve_stream(
        "m1",
        &[
            SessionUpdate::UserMessage(schema::UserMessage::new("u1")),
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
            SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
            before_user("cur-u2", "u2"),
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m2")),
        ],
    );
    assert_eq!(after_order, Some(schema::CursorId::new("cur-u2")));
}

#[test]
fn rejects_before_user_anchor_when_intervening_events_break_adjacency() {
    let intervening_events = [
        SessionUpdate::AgentMessage(schema::AgentMessage::new("m1b")),
        SessionUpdate::AgentMessageChunk(schema::ContentChunk::new("extra".into(), "m1b")),
        SessionUpdate::AgentThought(schema::AgentThought::new("t1")),
        SessionUpdate::AgentThoughtChunk(schema::ContentChunk::new("think".into(), "t1")),
        SessionUpdate::SessionMessage(schema::SessionMessage::new("s1")),
        SessionUpdate::SessionMessageChunk(schema::SessionMessageChunk::new("s1", "sys".into())),
        SessionUpdate::ToolCallUpdate(schema::ToolCallUpdate::new("tc1")),
        SessionUpdate::ToolCallContentChunk(schema::ToolCallContentChunk::new(
            "tc1",
            schema::ToolCallContent::Content(Box::new(schema::Content::new(
                schema::ContentBlock::from("out"),
            ))),
        )),
        SessionUpdate::CompactionUpdate(schema::CompactionUpdate::new("cmp1")),
        SessionUpdate::CompactionSummaryChunk(schema::CompactionSummaryChunk::new(
            "cmp1",
            "sum".into(),
        )),
        SessionUpdate::UserMessage(schema::UserMessage::new("")),
    ];

    for intervening in intervening_events {
        let resolved = resolve_stream(
            "m1",
            &[
                SessionUpdate::UserMessage(schema::UserMessage::new("u1")),
                SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
                intervening,
                SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
                before_user("cur-u2", "u2"),
                // Ensure we never fall back to a later forkable cursor.
                after_agent("cur-latest", "m2"),
            ],
        );
        assert_eq!(resolved, None);
    }
}

#[test]
fn rejects_revoked_wrong_position_and_ambiguous_anchors() {
    // Revoked fork capability.
    let revoked = resolve_stream(
        "m1",
        &[
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
            SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
            before_user("cur-u2", "u2"),
            SessionUpdate::CursorUpdate(
                schema::CursorUpdate::new("cur-u2").capabilities(MaybeUndefined::Null),
            ),
        ],
    );
    assert_eq!(revoked, None);

    // Wrong position: UserMessage After(u2) must never match Before(u2).
    let wrong_pos = resolve_stream(
        "m1",
        &[
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
            SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
            SessionUpdate::CursorUpdate(
                schema::CursorUpdate::new("cur-u2-after")
                    .anchor(schema::CursorAnchor::UserMessage(
                        schema::CursorMessageAnchor::new("u2", schema::CursorAnchorPosition::After),
                    ))
                    .capabilities(fork_caps()),
            ),
        ],
    );
    assert_eq!(wrong_pos, None);

    // Unproven: Before(u2) when M1 never appeared.
    let missing_target = resolve_stream(
        "m1",
        &[
            SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
            before_user("cur-u2", "u2"),
        ],
    );
    assert_eq!(missing_target, None);

    // Ambiguous: single cursor changes anchor.
    let changed_anchor = resolve_stream(
        "m1",
        &[
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
            SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
            before_user("cur-u2", "u2"),
            after_agent("cur-u2", "m2"),
        ],
    );
    assert_eq!(changed_anchor, None);

    // Ambiguous: two distinct forkable cursors for the same Before(u2) anchor.
    let two_cursors = resolve_stream(
        "m1",
        &[
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
            SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
            before_user("cur-u2-a", "u2"),
            before_user("cur-u2-b", "u2"),
        ],
    );
    assert_eq!(two_cursors, None);

    // Ambiguous: duplicate target message ID m1 later in stream.
    let duplicate_m = resolve_stream(
        "m1",
        &[
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
            SessionUpdate::UserMessage(schema::UserMessage::new("u2")),
            before_user("cur-u2", "u2"),
            SessionUpdate::AgentMessage(schema::AgentMessage::new("m1")),
        ],
    );
    assert_eq!(duplicate_m, None);
}

#[test]
fn turn_boundary_and_before_cursor_cut_excludes_next_user_message() {
    let turn1_updates = vec![
        SessionUpdate::UserMessage(schema::UserMessage::new("u1").content(vec!["first".into()])),
        SessionUpdate::AgentMessage(
            schema::AgentMessage::new("m1").content(vec!["reply 1".into()]),
        ),
    ];
    let turn2_updates = vec![
        before_user("cur-before-u2", "u2"),
        SessionUpdate::UserMessage(schema::UserMessage::new("u2").content(vec!["second".into()])),
        SessionUpdate::AgentMessage(
            schema::AgentMessage::new("m2").content(vec!["reply 2".into()]),
        ),
    ];

    let mut boundary = TurnBoundary::default();
    for update in &turn1_updates {
        boundary.observe(update);
    }
    let mut binding = Binding::new("/work".into(), "src-1".into());
    assert!(boundary.record(&mut binding, "turn-1"));
    assert_eq!(
        binding.turn_ends.get("turn-1").map(String::as_str),
        Some("m1")
    );

    let full_replay: Vec<_> = turn1_updates.into_iter().chain(turn2_updates).collect();
    let cursor = resolve_stream(binding.turn_ends.get("turn-1").unwrap(), &full_replay);
    assert_eq!(cursor, Some(schema::CursorId::new("cur-before-u2")));

    // Simulate child history cut strictly before u2.
    let cutoff = full_replay
        .iter()
        .position(|u| matches!(u, SessionUpdate::UserMessage(m) if m.message_id.0.as_ref() == "u2"))
        .unwrap();
    let mut collector = HistoryCollector::default();
    for update in full_replay.into_iter().take(cutoff) {
        collector.observe(update);
    }
    let child_history = collector.finish().unwrap();
    assert_eq!(child_history.len(), 2);
    assert_eq!(child_history[0].id, "u1");
    assert_eq!(child_history[1].id, "m1");
    assert!(child_history.iter().all(|m| m.id != "u2" && m.id != "m2"));
}

#[test]
fn worktree_fork_prefers_the_latest_verified_copy_of_the_turn() {
    let mut binding = Binding::new("/old".into(), "old".into());
    binding.turn_ends.insert("t".into(), "old-end".into());
    binding.archive();
    binding.cwd = "/new".into();
    binding.session_id = "new".into();
    binding.turn_ends.insert("t".into(), "new-end".into());
    select_fork_source(&mut binding, "t");
    assert_eq!(binding.session_id, "new");
    binding.archive();
    binding.session_id = "third".into();
    select_fork_source(&mut binding, "t");
    assert_eq!(binding.session_id, "new");
    assert_eq!(binding.turn_ends["t"], "new-end");
}
