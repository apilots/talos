use std::collections::HashMap;

use agent_client_protocol::v2::schema::*;
use talos_agent::AgentResult;
use talos_error::{ErrorCode, TalosError};

const MAX_IDENTITIES: usize = 16_384;
const MAX_IDENTITY_BYTES: usize = 4 * 1024 * 1024;

#[derive(Clone, Debug, Eq, Hash, PartialEq)]
enum Entity {
    Assistant(String),
    Thought(String),
    User(String),
    Tool(String),
}

impl Entity {
    fn id(&self) -> &str {
        match self {
            Self::Assistant(id) | Self::Thought(id) | Self::User(id) | Self::Tool(id) => id,
        }
    }
}

/// First admission survives presentation retention for the lifetime of this peer.
struct Admission {
    turn_id: Option<String>,
    announced: bool,
}

#[derive(Default)]
pub(super) struct Ownership {
    current_turn: Option<String>,
    replaying: bool,
    entities: HashMap<(String, Entity), Admission>,
    children: HashMap<String, Option<String>>,
    identity_bytes: usize,
}

impl Ownership {
    pub(super) fn begin_turn(&mut self, turn_id: &str) {
        self.current_turn = Some(turn_id.to_owned());
    }

    pub(super) fn begin_replay(&mut self) {
        self.replaying = true;
        self.current_turn = None;
    }

    pub(super) fn end_turn(&mut self) {
        self.current_turn = None;
    }

    pub(super) fn observe(
        &mut self,
        notification: &UpdateSessionNotification,
        root: &str,
    ) -> AgentResult<()> {
        let session = notification.session_id.0.as_ref();
        if session == root {
            match &notification.update {
                SessionUpdate::StateUpdate(StateUpdate::Idle(_)) => self.end_turn(),
                SessionUpdate::ReplayComplete(_) => self.replaying = false,
                _ => {}
            }
        }
        let owner = self.scope_owner(session, root).cloned();
        if let SessionUpdate::SubagentUpdate(child) = &notification.update {
            let id = child.session_id.0.as_ref();
            if !self.children.contains_key(id) {
                self.reserve(id.len() + owner.as_ref().map_or(0, String::len))?;
                self.children.insert(id.to_owned(), owner);
            }
        } else if let Some(entity) = entity(&notification.update) {
            let key = (session.to_owned(), entity);
            let announced = !matches!(notification.update, SessionUpdate::ToolCallContentChunk(_));
            if let Some(admission) = self.entities.get_mut(&key) {
                admission.announced |= announced;
            } else {
                self.reserve(
                    session.len() + key.1.id().len() + owner.as_ref().map_or(0, String::len),
                )?;
                self.entities.insert(
                    key,
                    Admission {
                        turn_id: owner,
                        announced,
                    },
                );
            }
        }
        Ok(())
    }

    pub(super) fn should_forward(
        &self,
        notification: &UpdateSessionNotification,
        root: &str,
    ) -> bool {
        if notification.session_id.0.as_ref() != root {
            return false;
        }
        match &notification.update {
            SessionUpdate::PlanUpdate(_)
            | SessionUpdate::PlanRemoved(_)
            | SessionUpdate::SubagentUpdate(_) => false,
            SessionUpdate::AgentMessage(_)
            | SessionUpdate::AgentThought(_)
            | SessionUpdate::UserMessage(_)
            | SessionUpdate::AgentMessageChunk(_)
            | SessionUpdate::AgentThoughtChunk(_)
            | SessionUpdate::UserMessageChunk(_)
            | SessionUpdate::ToolCallUpdate(_)
            | SessionUpdate::ToolCallContentChunk(_) => {
                let entity = entity(&notification.update).expect("forwarded entity");
                !self.replaying
                    && self.current_turn.as_ref().is_some_and(|current| {
                        self.entities
                            .get(&(root.to_owned(), entity))
                            .is_some_and(|admission| {
                                admission.announced && admission.turn_id.as_ref() == Some(current)
                            })
                    })
            }
            // Lifecycle and acknowledgements must reach the foreground pump.
            _ => true,
        }
    }

    pub(super) fn require_tool_context(
        &self,
        root: &str,
        session_id: &str,
        tool_call_id: Option<&str>,
        current_turn_id: &str,
    ) -> AgentResult<()> {
        let current = Some(current_turn_id);
        if self.replaying
            || self.current_turn.as_deref() != current
            || self.scope_owner(session_id, root).map(String::as_str) != current
            || tool_call_id.is_some_and(|id| {
                self.entities
                    .get(&(session_id.to_owned(), Entity::Tool(id.to_owned())))
                    .is_none_or(|admission| {
                        !admission.announced || admission.turn_id.as_deref() != current
                    })
            })
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "External tool scope does not belong to the active invocation",
            ));
        }
        Ok(())
    }

    fn scope_owner(&self, session: &str, root: &str) -> Option<&String> {
        if self.replaying {
            None
        } else if session == root {
            self.current_turn.as_ref()
        } else {
            self.children.get(session).and_then(Option::as_ref)
        }
    }

    fn reserve(&mut self, bytes: usize) -> AgentResult<()> {
        if self.entities.len() + self.children.len() >= MAX_IDENTITIES
            || bytes > MAX_IDENTITY_BYTES.saturating_sub(self.identity_bytes)
        {
            return Err(TalosError::new(
                ErrorCode::ProviderUnavailable,
                "The external Agent exceeded the connection identity budget",
            ));
        }
        self.identity_bytes += bytes;
        Ok(())
    }
}

fn entity(update: &SessionUpdate) -> Option<Entity> {
    Some(match update {
        SessionUpdate::AgentMessage(message) => Entity::Assistant(message.message_id.0.to_string()),
        SessionUpdate::AgentMessageChunk(message) => {
            Entity::Assistant(message.message_id.0.to_string())
        }
        SessionUpdate::AgentThought(message) => Entity::Thought(message.message_id.0.to_string()),
        SessionUpdate::AgentThoughtChunk(message) => {
            Entity::Thought(message.message_id.0.to_string())
        }
        SessionUpdate::UserMessage(message) => Entity::User(message.message_id.0.to_string()),
        SessionUpdate::UserMessageChunk(message) => Entity::User(message.message_id.0.to_string()),
        SessionUpdate::ToolCallUpdate(tool) => Entity::Tool(tool.tool_call_id.0.to_string()),
        SessionUpdate::ToolCallContentChunk(tool) => Entity::Tool(tool.tool_call_id.0.to_string()),
        _ => return None,
    })
}

#[cfg(test)]
#[path = "ownership_tests.rs"]
mod tests;
