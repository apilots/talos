use agent_protocol::AgentCommandIdentity;
use talos_agent_api::AgentUserInput;

/// Transport identities proposed to the owning Worker.
pub(crate) struct PreparedTurnSubmission {
    pub request_id: String,
    pub turn_id: String,
    pub message_id: String,
    pub command: Option<AgentCommandIdentity>,
}

#[derive(Debug, Clone)]
pub(crate) struct TurnRetryParams {
    pub input: AgentUserInput,
    pub client_message_id: String,
    pub retry_wake_token: Option<String>,
    pub retry_of_message_id: String,
}
