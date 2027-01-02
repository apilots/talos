use super::*;

pub(super) async fn execute_transition(
    config: &ConnectorSupervisorConfig,
    deps: &ConnectorSupervisorDeps,
    shared: &Arc<Mutex<SupervisorState>>,
    host_incarnation: &str,
    lease_expires_at: i64,
    transition: DesiredStateTransition,
) {
    match transition {
        DesiredStateTransition::StopConnector { desired_revision } => {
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
        DesiredStateTransition::EnsureTunnel {
            desired_revision,
            allocation_id,
            allocation_generation,
            binding_revision,
            origin,
            connector_token,
            epoch_changed,
        } => {
            let listener_status = match deps
                .restricted_listener
                .ensure_tunnel_running(TunnelListenerTarget {
                    host_incarnation: host_incarnation.to_owned(),
                    allocation_id: allocation_id.clone(),
                    binding_revision,
                    origin: origin.clone(),
                    lease_expires_at,
                })
                .await
            {
                Ok(status) => status,
                Err(error) => {
                    tracing::warn!(%error, "Failed to start restricted tunnel listener");
                    let _ = deps.restricted_listener.stop_tunnel().await;
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    guard.record_error(error.to_string());
                    guard.record_tunnel_status(
                        desired_revision,
                        &allocation_id,
                        allocation_generation,
                        binding_revision,
                        &origin,
                        None,
                    );
                    return;
                }
            };

            let current_status = deps.managed_connector.status().await;
            let already_matching = !epoch_changed
                && current_status.as_ref().is_some_and(|status| {
                    status.allocation_id == allocation_id
                        && status.allocation_generation == allocation_generation
                        && status.binding_revision == binding_revision
                        && matches!(
                            status.health,
                            ConnectorHealth::Ready | ConnectorHealth::Starting
                        )
                });

            let observed_status = if already_matching {
                current_status
            } else {
                if current_status.is_some() {
                    if let Err(error) = deps.managed_connector.stop().await {
                        tracing::warn!(%error, "Failed to stop previous managed connector");
                    }
                }
                match deps
                    .managed_connector
                    .start(ManagedConnectorTarget {
                        host_incarnation: host_incarnation.to_owned(),
                        allocation_id: allocation_id.clone(),
                        allocation_generation,
                        binding_revision,
                        origin: origin.clone(),
                        connector_token,
                        local_target: listener_status.local_target,
                    })
                    .await
                {
                    Ok(status) => Some(status),
                    Err(error) => {
                        tracing::warn!(%error, allocation_id = %allocation_id, allocation_generation, "Failed to start managed connector");
                        let _ = deps.restricted_listener.stop_tunnel().await;
                        let mut guard = shared.lock().expect("connector supervisor state lock");
                        guard.record_error(error.to_string());
                        None
                    }
                }
            };

            let mut guard = shared.lock().expect("connector supervisor state lock");
            guard.record_tunnel_status(
                desired_revision,
                &allocation_id,
                allocation_generation,
                binding_revision,
                &origin,
                observed_status.as_ref(),
            );
        }
        DesiredStateTransition::DrainTunnel {
            desired_revision,
            allocation_id,
            allocation_generation,
            binding_revision,
        } => {
            let activities = deps.activity_source.binding_activities();
            if has_blocking_tunnel_activity(&activities, &allocation_id, binding_revision) {
                let mut guard = shared.lock().expect("connector supervisor state lock");
                guard.record_draining(&allocation_id, allocation_generation, binding_revision);
                return;
            }

            if let Err(error) = deps.managed_connector.stop().await {
                tracing::warn!(%error, "Failed to stop managed connector during drain");
            }
            if let Err(error) = deps.restricted_listener.stop_tunnel().await {
                tracing::warn!(%error, "Failed to stop tunnel restricted listener during drain");
            }
            if !config.keep_restricted_listener_for_direct {
                if let Err(error) = deps.restricted_listener.stop().await {
                    tracing::warn!(%error, "Failed to stop restricted listener during drain");
                }
            }
            let mut guard = shared.lock().expect("connector supervisor state lock");
            guard.record_drain_completed(desired_revision, allocation_generation);
        }
    }
}
