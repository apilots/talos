use agent_client_protocol::{schema::MaybeUndefined, v2::schema::*};
use talos_agent::AgentResult;
use talos_agent_api::*;

pub(super) async fn update(
    update: &SessionUpdate,
    messages: &mut Vec<AgentSessionMessage>,
    output: &crate::output::Output,
) -> AgentResult<bool> {
    let (kind, id, content, append) = match update {
        SessionUpdate::AgentMessage(message) => (
            AgentSessionMessageKind::Assistant,
            &message.message_id,
            message.content.clone(),
            false,
        ),
        SessionUpdate::AgentThought(message) => (
            AgentSessionMessageKind::Reasoning,
            &message.message_id,
            message.content.clone(),
            false,
        ),
        SessionUpdate::UserMessage(message) => (
            AgentSessionMessageKind::User,
            &message.message_id,
            message.content.clone(),
            false,
        ),
        SessionUpdate::AgentMessageChunk(chunk) => (
            AgentSessionMessageKind::Assistant,
            &chunk.message_id,
            MaybeUndefined::Value(vec![chunk.content.clone()]),
            true,
        ),
        SessionUpdate::AgentThoughtChunk(chunk) => (
            AgentSessionMessageKind::Reasoning,
            &chunk.message_id,
            MaybeUndefined::Value(vec![chunk.content.clone()]),
            true,
        ),
        SessionUpdate::UserMessageChunk(chunk) => (
            AgentSessionMessageKind::User,
            &chunk.message_id,
            MaybeUndefined::Value(vec![chunk.content.clone()]),
            true,
        ),
        _ => return Ok(false),
    };
    let blocks = match content {
        MaybeUndefined::Undefined => return Ok(true),
        MaybeUndefined::Null => Vec::new(),
        MaybeUndefined::Value(blocks) => blocks,
    };
    let index = match messages
        .iter()
        .position(|message| message.kind == kind && message.message_id == id.0.as_ref())
    {
        Some(index) => index,
        None => {
            messages.push(AgentSessionMessage {
                message_id: id.0.to_string(),
                kind,
                blocks: Vec::new(),
                truncated: false,
            });
            messages.len() - 1
        }
    };
    let message = &mut messages[index];
    if !append {
        message.blocks.clear();
        message.truncated = false;
    }
    for content in blocks {
        let role = match kind {
            AgentSessionMessageKind::User => AgentAttachmentRole::User,
            AgentSessionMessageKind::Assistant => AgentAttachmentRole::Assistant,
            AgentSessionMessageKind::Reasoning => AgentAttachmentRole::Reasoning,
        };
        for block in output.block(content, role).await? {
            if append {
                match (message.blocks.last_mut(), &block) {
                    (
                        Some(AgentMessageBlockContent::UserContent(
                            talos_types::AgentUserContent::Text { text: current },
                        )),
                        AgentMessageBlockContent::UserContent(
                            talos_types::AgentUserContent::Text { text },
                        ),
                    ) => {
                        current.push_str(text);
                        continue;
                    }
                    (
                        Some(AgentMessageBlockContent::AssistantText(current)),
                        AgentMessageBlockContent::AssistantText(text),
                    ) => {
                        current.text.push_str(&text.text);
                        continue;
                    }
                    (
                        Some(AgentMessageBlockContent::Reasoning(current)),
                        AgentMessageBlockContent::Reasoning(text),
                    ) => {
                        current.text.push_str(&text.text);
                        continue;
                    }
                    _ => {}
                }
            }
            message.blocks.push(block);
        }
    }
    Ok(true)
}

pub(super) fn trim(
    messages: &mut Vec<AgentSessionMessage>,
    truncated: &mut bool,
    limit: usize,
    text_limit: usize,
) {
    if messages.len() > limit {
        messages.drain(..messages.len() - limit);
        *truncated = true;
    }
    for message in messages {
        for block in &mut message.blocks {
            let text = match block {
                AgentMessageBlockContent::AssistantText(text) => &mut text.text,
                AgentMessageBlockContent::Reasoning(text) => &mut text.text,
                AgentMessageBlockContent::UserContent(talos_types::AgentUserContent::Text {
                    text,
                }) => text,
                _ => continue,
            };
            if text.len() > text_limit {
                let mut start = text.len() - text_limit;
                while !text.is_char_boundary(start) {
                    start += 1;
                }
                text.drain(..start);
                message.truncated = true;
            }
        }
    }
}

pub(super) fn trim_root(snapshot: &mut AgentSessionActivity) {
    let text_blocks = snapshot
        .messages
        .iter()
        .flat_map(|message| &message.blocks)
        .filter(|block| {
            matches!(
                block,
                AgentMessageBlockContent::AssistantText(_)
                    | AgentMessageBlockContent::Reasoning(_)
                    | AgentMessageBlockContent::UserContent(
                        talos_types::AgentUserContent::Text { .. }
                    )
            )
        })
        .count();
    let text_limit = (256 * 1024 / text_blocks.max(1)).clamp(1, 64 * 1024);
    trim(
        &mut snapshot.messages,
        &mut snapshot.messages_truncated,
        32,
        text_limit,
    );
}

#[cfg(test)]
#[path = "messages_tests.rs"]
mod tests;
