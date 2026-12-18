//! Product-side embedded Worker ownership, scan scope, and queue priority lifecycle on `TalosService`.

use std::sync::Arc;

use super::TalosService;
use crate::turn::EmbeddedSessionDeliveryPort;
use crate::ServiceResult;

impl TalosService {
    /// Share the local runtime fence with the cohosted Worker through composition.
    pub fn set_session_owner(&self, owner: talos_run_control::SessionOwner) {
        self.turns.set_session_owner(owner);
    }

    /// Configure product scheduling independently of the local runtime fence.
    pub fn set_session_scan_scope(&self, scope: agent_protocol::SessionScanScope) {
        self.turns.set_session_scan_scope(scope);
    }

    pub fn background_scan_enabled(&self) -> bool {
        self.turns.background_scan_enabled()
    }

    /// Attach the direct in-process embedded Worker delivery port (personal or embedded Server).
    pub fn set_embedded_session_delivery_port(&self, port: Arc<dyn EmbeddedSessionDeliveryPort>) {
        self.turns.set_embedded_session_delivery_port(port);
    }

    /// Claim a durable monotonic epoch and reconcile this live owner's in-memory User queue
    /// snapshot against the cohosted embedded Worker.
    pub async fn reconcile_session_queue_owner(&self) -> ServiceResult<()> {
        self.turns.reconcile_session_queue_owner().await
    }

    /// Bounded recovery for embedded Sessions with pending User input or dirty priority
    /// publications, independent of installed automation.
    pub async fn recover_embedded_session_queues(&self) -> ServiceResult<usize> {
        self.turns.recover_embedded_session_queues().await
    }
}
