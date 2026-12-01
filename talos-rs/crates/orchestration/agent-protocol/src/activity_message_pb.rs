//! Session-owned message content without invented lifecycle fields.
use crate::harness_pb;
use agent_pb as pb;
use talos_agent_api::{
    AgentAssistantText, AgentMessageBlockContent, AgentReasoning, AgentSessionMessage,
    AgentSessionMessageKind,
};
use talos_error::{ErrorCode, TalosError, TalosResult};

pub(super) fn encode_message(message: AgentSessionMessage) -> TalosResult<pb::AgentSessionMessage> {
    use pb::agent_session_message_block::Content;
    Ok(pb::AgentSessionMessage {
        truncated: message.truncated,
        message_id: message.message_id,
        kind: match message.kind {
            AgentSessionMessageKind::User => 1,
            AgentSessionMessageKind::Assistant => 2,
            AgentSessionMessageKind::Reasoning => 3,
        },
        blocks: message
            .blocks
            .into_iter()
            .map(|block| {
                Ok(pb::AgentSessionMessageBlock {
                    content: Some(match block {
                        AgentMessageBlockContent::UserContent(content) => {
                            Content::UserContent(harness_pb::encode_user_content(content))
                        }
                        AgentMessageBlockContent::AssistantText(content) => {
                            Content::AssistantText(pb::AssistantText {
                                phase: harness_pb::encode_phase(content.phase),
                                text: content.text,
                            })
                        }
                        AgentMessageBlockContent::Reasoning(content) => {
                            Content::Reasoning(content.text)
                        }
                        AgentMessageBlockContent::Attachment(content) => {
                            Content::Attachment(harness_pb::encode_attachment(content))
                        }
                        AgentMessageBlockContent::ResourceReference(content) => {
                            Content::ResourceReference(harness_pb::encode_resource_reference(
                                content,
                            ))
                        }
                        _ => return Err(invalid()),
                    }),
                })
            })
            .collect::<TalosResult<_>>()?,
    })
}

pub(super) fn decode_message(message: pb::AgentSessionMessage) -> TalosResult<AgentSessionMessage> {
    use pb::agent_session_message_block::Content;
    Ok(AgentSessionMessage {
        truncated: message.truncated,
        message_id: message.message_id,
        kind: match message.kind {
            1 => AgentSessionMessageKind::User,
            2 => AgentSessionMessageKind::Assistant,
            3 => AgentSessionMessageKind::Reasoning,
            _ => return Err(invalid()),
        },
        blocks: message
            .blocks
            .into_iter()
            .map(|block| match block.content.ok_or_else(invalid)? {
                Content::UserContent(content) => harness_pb::decode_user_content(content)
                    .map(AgentMessageBlockContent::UserContent),
                Content::AssistantText(content) => Ok(AgentMessageBlockContent::AssistantText(
                    AgentAssistantText {
                        phase: harness_pb::decode_phase(content.phase)?,
                        text: content.text,
                    },
                )),
                Content::Attachment(content) => {
                    harness_pb::decode_attachment(content).map(AgentMessageBlockContent::Attachment)
                }
                Content::ResourceReference(content) => {
                    harness_pb::decode_resource_reference(content)
                        .map(AgentMessageBlockContent::ResourceReference)
                }
                Content::Reasoning(text) => {
                    Ok(AgentMessageBlockContent::Reasoning(AgentReasoning { text }))
                }
            })
            .collect::<TalosResult<_>>()?,
    })
}

fn invalid() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Session message transport is invalid.",
    )
}
