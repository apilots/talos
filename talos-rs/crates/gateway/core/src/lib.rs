mod artifact;
mod automation;
mod computers;
mod file;
mod forwarding;
mod fs;
mod profile;
mod project;
mod session;
mod swarm;
mod swarm_role;
mod turn;
mod user_auth;

use std::sync::Arc;
use talos_error::TalosResult;
use talos_service::TalosService;

pub use swarm_role::SwarmRoleSocket;
pub use talos_service::{
    read_trusted_ca, FileByteStream, McpOAuthCallbackOutcome, TimelineSubscription,
    TimelineSubscriptionCloseReason, TimelineSubscriptionClosed, TimelineSubscriptionMessage,
};

pub struct Gateway {
    pub(crate) service: Arc<TalosService>,
}

impl Gateway {
    pub fn new(service: Arc<TalosService>) -> Self {
        Self { service }
    }
}

pub(crate) fn require_non_empty(value: &str, field: &str) -> TalosResult<()> {
    if value.trim().is_empty() {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            format!("{field} is required"),
        ));
    }
    Ok(())
}
