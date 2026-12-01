use super::*;
use agent_client_protocol::v2::schema::AgentMessage as AcpMessage;

#[tokio::test]
async fn root_text_and_thought_survive_the_retained_idle_snapshot() {
    let output = crate::output::Output::new(None, "owner".into());
    let mut snapshot = AgentSessionActivity {
        foreground: AgentForegroundState::Idle,
        ..Default::default()
    };
    for update in [
        SessionUpdate::AgentMessage(
            AcpMessage::new("background")
                .content(vec![ContentBlock::Text(TextContent::new("complete"))]),
        ),
        SessionUpdate::AgentMessageChunk(ContentChunk::new(
            ContentBlock::Text(TextContent::new(" result")),
            "background",
        )),
        SessionUpdate::AgentThought(
            AgentThought::new("background")
                .content(vec![ContentBlock::Text(TextContent::new("reasoning"))]),
        ),
    ] {
        assert!(super::update(&update, &mut snapshot.messages, &output)
            .await
            .unwrap());
    }
    let retained: AgentSessionActivity =
        serde_json::from_slice(&serde_json::to_vec(&snapshot).unwrap()).unwrap();
    assert_eq!(retained, snapshot);
    assert!(matches!(
        &retained.messages[0].blocks[0],
        AgentMessageBlockContent::AssistantText(text) if text.text == "complete result"
    ));
    assert!(matches!(
        &retained.messages[1].blocks[0],
        AgentMessageBlockContent::Reasoning(text) if text.text == "reasoning"
    ));
}

#[tokio::test]
async fn root_authoritative_text_clear_and_retention_remain_explicit() {
    let output = crate::output::Output::new(None, "owner".into());
    let mut messages = Vec::new();
    for text in ["old", "replacement"] {
        super::update(
            &SessionUpdate::AgentMessage(
                AcpMessage::new("background")
                    .content(vec![ContentBlock::Text(TextContent::new(text))]),
            ),
            &mut messages,
            &output,
        )
        .await
        .unwrap();
    }
    let mut truncated = false;
    trim(&mut messages, &mut truncated, 32, 5);
    assert!(messages[0].truncated);
    assert!(matches!(
        &messages[0].blocks[0],
        AgentMessageBlockContent::AssistantText(text) if text.text == "ement"
    ));
    super::update(
        &SessionUpdate::AgentMessage(AcpMessage::new("background").content(Vec::new())),
        &mut messages,
        &output,
    )
    .await
    .unwrap();
    assert!(messages[0].blocks.is_empty());
    assert!(!messages[0].truncated);
}

#[test]
fn retained_root_text_has_a_shared_budget_across_messages() {
    let mut snapshot = AgentSessionActivity::default();
    for id in 0..32 {
        snapshot.messages.push(AgentSessionMessage {
            message_id: id.to_string(),
            kind: AgentSessionMessageKind::Reasoning,
            blocks: vec![AgentMessageBlockContent::Reasoning(AgentReasoning {
                text: "x".repeat(64 * 1024),
            })],
            truncated: false,
        });
    }
    trim_root(&mut snapshot);
    let bytes = snapshot
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .map(|block| match block {
            AgentMessageBlockContent::Reasoning(text) => text.text.len(),
            _ => unreachable!("Only reasoning was inserted"),
        })
        .sum::<usize>();
    assert_eq!(bytes, 256 * 1024);
    assert!(snapshot.messages.iter().all(|message| message.truncated));
}
