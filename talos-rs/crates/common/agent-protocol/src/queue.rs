//! Commands executed by the Session's Worker.
use talos_types::{AgentUserInput, AutomationTurnOrigin, MessageQueue, StartTurnResponse};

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
    AddLoop {
        input: AgentUserInput,
        origin: AutomationTurnOrigin,
    },
    RemoveLoop(String),
    Dispatch,
    ExplicitLoop {
        loop_id: String,
        cancelled_turn_id: String,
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
