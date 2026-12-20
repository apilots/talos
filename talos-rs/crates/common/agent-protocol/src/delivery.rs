//! Session delivery commands bound to an authorized Worker.
use talos_types::{AgentTurnRef, SessionDeliveryAuthor, SessionSendRequest, SessionSendResponse};

#[derive(Clone, Debug)]
pub enum DeliveryScope {
    Saved(Box<crate::AgentSessionContext>),
    Prepared(Box<crate::AgentContext>),
}
impl DeliveryScope {
    pub fn session(&self) -> &crate::AgentSessionContext {
        match self {
            Self::Saved(session) => session,
            Self::Prepared(context) => &context.session,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DeliveryCommand {
    InvalidatePolicy,
    Replay(SessionSendRequest),
    Reserve(SessionSendRequest),
    Attribution { delivery_ids: Vec<String> },
}

pub const DELIVERY_ATTRIBUTION_PAGE: usize = 128;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct DeliveryReply {
    pub receipt: Option<SessionSendResponse>,
    pub attributions: Vec<DeliveryAttribution>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeliveryAttribution {
    pub delivery_id: String,
    pub target_session_id: String,
    pub target_generation: u64,
    pub admitted_turn_id: Option<String>,
    pub trigger_source: SessionDeliveryAuthor,
    pub message_id: String,
    pub author: SessionDeliveryAuthor,
    pub forward_source_turn: Option<AgentTurnRef>,
    pub forward_source_generation: Option<u64>,
    pub author_source_turn: Option<AgentTurnRef>,
    pub author_source_generation: Option<u64>,
}
