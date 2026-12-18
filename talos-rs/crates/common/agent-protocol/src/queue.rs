//! Commands executed by the Session's Worker.
use talos_types::{AgentUserInput, MessageQueue, StartTurnResponse};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueueCommand {
    List,
    Add(AgentUserInput),
    Update {
        message_id: String,
        input: AgentUserInput,
    },
    Delete(String),
    Reorder {
        message_ids: Vec<String>,
    },
    Start {
        message_id: Option<String>,
    },
    Steer {
        message_id: String,
        turn_id: String,
        command: Option<crate::AgentCommandIdentity>,
    },
    Watch(u64),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueueReply {
    pub queue: MessageQueue,
    pub started: Option<StartTurnResponse>,
    pub reserved: Vec<String>,
    pub revision: u64,
    pub active: bool,
}
