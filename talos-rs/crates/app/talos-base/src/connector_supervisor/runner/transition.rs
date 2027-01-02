use super::*;

pub(super) async fn stop_connector(
    config: &ConnectorSupervisorConfig,
    deps: &ConnectorSupervisorDeps,
    shared: &Arc<Mutex<SupervisorState>>,
    desired_revision: u64,
) {
    if let Err(error) = deps.managed_connector.stop().await {
        tracing::warn!(%error, "Failed to stop managed connector");
    }
    if let Err(error) = deps.restricted_listener.stop_tunnel().await {
        tracing::warn!(%error, "Failed to stop tunnel restricted listener");
    }
    if !config.keep_restricted_listener_for_direct {
        if let Err(error) = deps.restricted_listener.stop().await {
            tracing::warn!(%error, "Failed to stop restricted listener");
        }
    }
    let mut guard = shared.lock().expect("connector supervisor state lock");
    guard.record_stopped(desired_revision);
}
