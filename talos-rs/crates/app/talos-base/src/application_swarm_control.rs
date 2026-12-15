//! Thin host adapter binding Worker `SwarmControl` tool ports to `TalosService`.

use std::sync::Arc;

use talos_service::{SwarmToolVisibility, TalosService};
use talos_tools::{SwarmControl, SwarmControlFuture, SwarmToolRole};
use talos_types::SwarmToolRequest;

pub(crate) struct ApplicationSwarmControl {
    service: Arc<TalosService>,
}

impl ApplicationSwarmControl {
    pub(crate) fn new(service: Arc<TalosService>) -> Self {
        Self { service }
    }
}

impl SwarmControl for ApplicationSwarmControl {
    fn execute(&self, request: SwarmToolRequest) -> SwarmControlFuture<'_> {
        Box::pin(self.service.execute_swarm_tool(request))
    }

    fn session_role<'a>(&'a self, session_id: &'a str) -> SwarmControlFuture<'a, SwarmToolRole> {
        Box::pin(async move {
            let visibility = self.service.swarm_tool_visibility(session_id).await?;
            Ok(match visibility {
                SwarmToolVisibility::Hidden => SwarmToolRole::Hidden,
                SwarmToolVisibility::Member(_) => SwarmToolRole::Member,
                SwarmToolVisibility::Coordinator => SwarmToolRole::Coordinator,
            })
        })
    }
}
