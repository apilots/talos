//! Execution of validated [`super::command_fence::FencedTransition`] actions
//! against the Host's restricted listener, managed connector, and activity source.

use std::sync::{Arc, Mutex};

use talos_types::computer_routes::{
    ConnectorCommand, ConnectorCommandAck, ConnectorCommandAckOutcome, ConnectorCommandAction,
    RouteBindingActivity, RouteKind, RouteReadiness, CONNECTOR_COMMAND_FENCE_PROTOCOL_V1,
};

use super::command_fence::FencedTransition;
use super::state::SupervisorState;
use super::{
    ConnectorHealth, ConnectorSupervisorConfig, ConnectorSupervisorDeps, ManagedConnectorStatus,
    ManagedConnectorTarget, TunnelListenerTarget,
};

/// Execute a validated [`FencedTransition`] against the Host's restricted
/// listener, managed connector controller, and activity source.
///
/// Returns `true` when the transition left the route unavailable and the owning
/// supervisor should retry reconciliation with bounded backoff.
pub(crate) async fn execute_fenced_transition(
    config: &ConnectorSupervisorConfig,
    deps: &ConnectorSupervisorDeps,
    shared: &Arc<Mutex<SupervisorState>>,
    host_incarnation: &str,
    lease_expires_at: i64,
    transition: FencedTransition,
) -> bool {
    match transition {
        FencedTransition::IdempotentAck { .. } => {
            // Preserve previously recorded ACK and connector state without restart.
            false
        }
        FencedTransition::Run {
            desired_revision,
            command,
            origin,
            connector_token,
            epoch_changed,
        } => {
            let was_draining = {
                let guard = shared.lock().expect("connector supervisor state lock");
                guard
                    .snapshot()
                    .active_allocation
                    .as_ref()
                    .is_some_and(|a| a.draining)
            };
            let observed = start_or_reuse_tunnel(
                deps,
                shared,
                host_incarnation,
                lease_expires_at,
                &command,
                &origin,
                connector_token,
                epoch_changed,
            )
            .await;
            if observed.is_some() {
                match deps
                    .restricted_listener
                    .unfence_tunnel_admissions(&command.allocation_id, command.binding_revision)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) if was_draining => {
                        tracing::warn!(
                            allocation_id = %command.allocation_id,
                            binding_revision = command.binding_revision,
                            "Restricted listener did not reopen Tunnel admissions during post-drain Run; keeping route unavailable"
                        );
                        let _ = deps.restricted_listener.status().await;
                        record_resume_reopen_failure(
                            shared,
                            desired_revision,
                            &command,
                            Some(&origin),
                            "Restricted listener did not reopen Tunnel admissions for the exact allocation.",
                        );
                        return true;
                    }
                    Ok(false) => {}
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            allocation_id = %command.allocation_id,
                            binding_revision = command.binding_revision,
                            "Failed to reopen Tunnel admissions during Run; keeping route unavailable"
                        );
                        let _ = deps.restricted_listener.status().await;
                        record_resume_reopen_failure(
                            shared,
                            desired_revision,
                            &command,
                            Some(&origin),
                            error.to_string(),
                        );
                        return true;
                    }
                }
            }
            record_run_outcome(
                shared,
                desired_revision,
                &command,
                &origin,
                observed.as_ref(),
            );
            observed.is_none()
        }
        FencedTransition::Keep {
            desired_revision,
            command,
        } => {
            let current_status = deps.managed_connector.status().await;
            let mismatched_running = current_status.as_ref().is_some_and(|s| {
                !matches!(s.health, ConnectorHealth::Stopped)
                    && (s.allocation_id != command.allocation_id
                        || s.allocation_generation != command.allocation_generation
                        || s.binding_revision != command.binding_revision)
            });
            if mismatched_running {
                tracing::warn!(
                    allocation_id = %command.allocation_id,
                    binding_revision = command.binding_revision,
                    "Stopping stale mismatched connector observed during Keep"
                );
                if let Err(error) = deps.managed_connector.stop().await {
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    guard.record_error(error.to_string());
                    guard.command_fence.pending_ack = None;
                    return true;
                }
            }
            let matching = current_status.as_ref().filter(|s| {
                s.allocation_id == command.allocation_id
                    && s.allocation_generation == command.allocation_generation
                    && s.binding_revision == command.binding_revision
                    && matches!(s.health, ConnectorHealth::Ready | ConnectorHealth::Starting)
            });
            let mut guard = shared.lock().expect("connector supervisor state lock");
            let has_cred = guard.command_fence.has_credential_for(
                &command.allocation_id,
                command.allocation_generation,
                command.binding_revision,
            );
            let outcome = if has_cred {
                match matching.map(|s| &s.health) {
                    Some(ConnectorHealth::Ready) => {
                        guard.record_keep_status(desired_revision, &command, RouteReadiness::Ready);
                        ConnectorCommandAckOutcome::Ready
                    }
                    Some(ConnectorHealth::Starting) => {
                        guard.record_keep_status(
                            desired_revision,
                            &command,
                            RouteReadiness::Starting,
                        );
                        ConnectorCommandAckOutcome::Starting
                    }
                    _ => {
                        guard.command_fence.credential_binding = None;
                        guard.record_keep_status(
                            desired_revision,
                            &command,
                            RouteReadiness::Unavailable,
                        );
                        ConnectorCommandAckOutcome::Unavailable
                    }
                }
            } else {
                guard.command_fence.credential_binding = None;
                guard.record_keep_status(desired_revision, &command, RouteReadiness::Unavailable);
                ConnectorCommandAckOutcome::Unavailable
            };
            guard.command_fence.pending_ack = Some(make_simple_ack(&command, outcome));
            outcome == ConnectorCommandAckOutcome::Unavailable
        }
        FencedTransition::Drain {
            desired_revision: _,
            command,
        } => {
            // Atomically fence Tunnel admissions under the admission gate lock and
            // require a valid, identifier-matching post-fence sample before emitting
            // any Drain ACK. Direct ingress stays completely live.
            let fenced_sample = match deps
                .restricted_listener
                .fence_tunnel_admissions(&command.allocation_id, command.binding_revision)
                .await
            {
                Ok(Some(sample))
                    if sample.kind == RouteKind::Tunnel
                        && sample.route_id == command.allocation_id
                        && sample.binding_revision == command.binding_revision =>
                {
                    sample
                }
                Ok(Some(_)) => {
                    tracing::warn!(
                        allocation_id = %command.allocation_id,
                        binding_revision = command.binding_revision,
                        "Withholding Drain ACK: fence_tunnel_admissions returned mismatched binding identifiers"
                    );
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    guard.record_error(
                        "Tunnel admission fence returned mismatched binding identifiers.",
                    );
                    guard.record_draining(
                        &command.allocation_id,
                        command.allocation_generation,
                        command.binding_revision,
                    );
                    guard.command_fence.pending_ack = None;
                    return true;
                }
                Ok(None) => {
                    tracing::warn!(
                        allocation_id = %command.allocation_id,
                        binding_revision = command.binding_revision,
                        "Withholding Drain ACK: no matching Tunnel admission gate was fenced"
                    );
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    guard.record_error(
                        "Tunnel admission fence returned no authoritative post-fence activity sample.",
                    );
                    guard.record_draining(
                        &command.allocation_id,
                        command.allocation_generation,
                        command.binding_revision,
                    );
                    guard.command_fence.pending_ack = None;
                    return true;
                }
                Err(error) => {
                    tracing::warn!(%error, "Failed to fence Tunnel admissions during Drain");
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    guard.record_error(error.to_string());
                    guard.record_draining(
                        &command.allocation_id,
                        command.allocation_generation,
                        command.binding_revision,
                    );
                    guard.command_fence.pending_ack = None;
                    return true;
                }
            };

            let activities = deps.activity_source.binding_activities();
            let (activity_generation, pending_count, active_count) = sample_tunnel_activity(
                Some(&fenced_sample),
                &activities,
                &command.allocation_id,
                command.binding_revision,
            );

            let outcome = if pending_count == 0 && active_count == 0 {
                ConnectorCommandAckOutcome::DrainedZero
            } else {
                ConnectorCommandAckOutcome::AbortedActive
            };

            // Keep the Tunnel admission gate closed and existing connector/sessions
            // untouched until Control sends either distinct `Stop` or `Resume`.
            let mut guard = shared.lock().expect("connector supervisor state lock");
            guard.record_draining(
                &command.allocation_id,
                command.allocation_generation,
                command.binding_revision,
            );
            guard.command_fence.pending_ack = Some(ConnectorCommandAck {
                protocol_version: CONNECTOR_COMMAND_FENCE_PROTOCOL_V1,
                action: ConnectorCommandAction::Drain,
                command_epoch: command.command_epoch,
                allocation_id: command.allocation_id,
                allocation_generation: command.allocation_generation,
                binding_revision: command.binding_revision,
                host_incarnation: command.host_incarnation,
                lease_tag: command.lease_tag,
                outcome,
                admission_fenced: Some(true),
                activity_generation: Some(activity_generation),
                pending_count: Some(pending_count),
                active_count: Some(active_count),
            });
            false
        }
        FencedTransition::Stop {
            desired_revision,
            command,
        } => {
            // Distinct Stop: stop connector, verify exit, and stop Tunnel listener
            // before emitting Stopped ACK. Preserve any active Direct listener.
            if let Err(error) = deps.managed_connector.stop().await {
                tracing::warn!(%error, "Failed to stop managed connector on fenced Stop");
                let mut guard = shared.lock().expect("connector supervisor state lock");
                guard.record_error(error.to_string());
                guard.command_fence.pending_ack = None;
                return true;
            }
            let still_running = deps
                .managed_connector
                .status()
                .await
                .is_some_and(|s| !matches!(s.health, ConnectorHealth::Stopped));
            if still_running {
                tracing::warn!("Managed connector still running after Stop; withholding Stop ACK");
                let mut guard = shared.lock().expect("connector supervisor state lock");
                guard.record_error("Managed connector did not exit after Stop command.");
                guard.command_fence.pending_ack = None;
                return true;
            }

            if let Err(error) = deps.restricted_listener.stop_tunnel().await {
                tracing::warn!(%error, "Failed to stop tunnel restricted listener on fenced Stop; withholding Stop ACK");
                let mut guard = shared.lock().expect("connector supervisor state lock");
                guard.record_error(error.to_string());
                guard.command_fence.pending_ack = None;
                return true;
            }

            let direct_active = config.keep_restricted_listener_for_direct
                || deps
                    .restricted_listener
                    .status()
                    .await
                    .is_some_and(|status| status.direct_endpoint.is_some());
            if !direct_active {
                if let Err(error) = deps.restricted_listener.stop().await {
                    tracing::warn!(%error, "Failed to stop restricted listener on fenced Stop; withholding Stop ACK");
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    guard.record_error(error.to_string());
                    guard.command_fence.pending_ack = None;
                    return true;
                }
            }

            let mut guard = shared.lock().expect("connector supervisor state lock");
            guard.record_fenced_stop_completed(
                desired_revision,
                &command.allocation_id,
                command.binding_revision,
            );
            guard.command_fence.pending_ack = Some(make_simple_ack(
                &command,
                ConnectorCommandAckOutcome::Stopped,
            ));
            false
        }
        FencedTransition::Resume {
            desired_revision,
            command,
            origin_and_token,
            epoch_changed,
        } => {
            if let Some((origin, connector_token)) = origin_and_token {
                let observed = start_or_reuse_tunnel(
                    deps,
                    shared,
                    host_incarnation,
                    lease_expires_at,
                    &command,
                    &origin,
                    connector_token,
                    epoch_changed,
                )
                .await;
                if observed.is_none() {
                    record_run_outcome(shared, desired_revision, &command, &origin, None);
                    return true;
                }
                match deps
                    .restricted_listener
                    .unfence_tunnel_admissions(&command.allocation_id, command.binding_revision)
                    .await
                {
                    Ok(true) => {
                        record_run_outcome(
                            shared,
                            desired_revision,
                            &command,
                            &origin,
                            observed.as_ref(),
                        );
                        false
                    }
                    Ok(false) => {
                        tracing::warn!(
                            allocation_id = %command.allocation_id,
                            binding_revision = command.binding_revision,
                            "Restricted listener did not reopen Tunnel admissions during Resume; keeping route unavailable"
                        );
                        let _ = deps.restricted_listener.status().await;
                        record_resume_reopen_failure(
                            shared,
                            desired_revision,
                            &command,
                            Some(&origin),
                            "Restricted listener did not reopen Tunnel admissions for the exact allocation.",
                        );
                        true
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            allocation_id = %command.allocation_id,
                            binding_revision = command.binding_revision,
                            "Failed to reopen Tunnel admissions during Resume; keeping route unavailable"
                        );
                        let _ = deps.restricted_listener.status().await;
                        record_resume_reopen_failure(
                            shared,
                            desired_revision,
                            &command,
                            Some(&origin),
                            error.to_string(),
                        );
                        true
                    }
                }
            } else {
                match deps
                    .restricted_listener
                    .unfence_tunnel_admissions(&command.allocation_id, command.binding_revision)
                    .await
                {
                    Ok(true) => {}
                    Ok(false) => {
                        tracing::warn!(
                            allocation_id = %command.allocation_id,
                            binding_revision = command.binding_revision,
                            "Restricted listener did not reopen Tunnel admissions during credential-free Resume; keeping route unavailable"
                        );
                        let _ = deps.restricted_listener.status().await;
                        record_resume_reopen_failure(
                            shared,
                            desired_revision,
                            &command,
                            None,
                            "Restricted listener did not reopen Tunnel admissions for the exact allocation.",
                        );
                        return true;
                    }
                    Err(error) => {
                        tracing::warn!(
                            %error,
                            allocation_id = %command.allocation_id,
                            binding_revision = command.binding_revision,
                            "Failed to reopen Tunnel admissions during credential-free Resume; keeping route unavailable"
                        );
                        let _ = deps.restricted_listener.status().await;
                        record_resume_reopen_failure(
                            shared,
                            desired_revision,
                            &command,
                            None,
                            error.to_string(),
                        );
                        return true;
                    }
                }

                let current_status = deps.managed_connector.status().await;
                let matching = current_status.as_ref().filter(|s| {
                    s.allocation_id == command.allocation_id
                        && s.allocation_generation == command.allocation_generation
                        && s.binding_revision == command.binding_revision
                        && matches!(s.health, ConnectorHealth::Ready | ConnectorHealth::Starting)
                });
                let mut guard = shared.lock().expect("connector supervisor state lock");
                let has_cred = guard.command_fence.has_credential_for(
                    &command.allocation_id,
                    command.allocation_generation,
                    command.binding_revision,
                );
                let outcome = if has_cred {
                    match matching.map(|s| &s.health) {
                        Some(ConnectorHealth::Ready) => {
                            guard.record_keep_status(
                                desired_revision,
                                &command,
                                RouteReadiness::Ready,
                            );
                            ConnectorCommandAckOutcome::Ready
                        }
                        Some(ConnectorHealth::Starting) => {
                            guard.record_keep_status(
                                desired_revision,
                                &command,
                                RouteReadiness::Starting,
                            );
                            ConnectorCommandAckOutcome::Starting
                        }
                        _ => {
                            guard.command_fence.credential_binding = None;
                            guard.set_tunnel_local_target(None);
                            guard.record_keep_status(
                                desired_revision,
                                &command,
                                RouteReadiness::Unavailable,
                            );
                            ConnectorCommandAckOutcome::Unavailable
                        }
                    }
                } else {
                    guard.command_fence.credential_binding = None;
                    guard.set_tunnel_local_target(None);
                    guard.record_keep_status(
                        desired_revision,
                        &command,
                        RouteReadiness::Unavailable,
                    );
                    ConnectorCommandAckOutcome::Unavailable
                };
                guard.command_fence.pending_ack = Some(make_simple_ack(&command, outcome));
                outcome == ConnectorCommandAckOutcome::Unavailable
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn start_or_reuse_tunnel(
    deps: &ConnectorSupervisorDeps,
    shared: &Arc<Mutex<SupervisorState>>,
    host_incarnation: &str,
    lease_expires_at: i64,
    command: &ConnectorCommand,
    origin: &str,
    connector_token: String,
    epoch_changed: bool,
) -> Option<ManagedConnectorStatus> {
    let listener_status = match deps
        .restricted_listener
        .ensure_tunnel_running(TunnelListenerTarget {
            host_incarnation: host_incarnation.to_owned(),
            allocation_id: command.allocation_id.clone(),
            binding_revision: command.binding_revision,
            origin: origin.to_owned(),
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
            return None;
        }
    };

    let current_status = deps.managed_connector.status().await;
    let same_local_target = {
        let guard = shared.lock().expect("connector supervisor state lock");
        guard.tunnel_local_target() == Some(listener_status.local_target.as_str())
    };
    let already_matching = !epoch_changed
        && same_local_target
        && current_status.as_ref().is_some_and(|status| {
            status.allocation_id == command.allocation_id
                && status.allocation_generation == command.allocation_generation
                && status.binding_revision == command.binding_revision
                && matches!(
                    status.health,
                    ConnectorHealth::Ready | ConnectorHealth::Starting
                )
        });

    if already_matching {
        return current_status;
    }

    if current_status.is_some() {
        if let Err(error) = deps.managed_connector.stop().await {
            tracing::warn!(%error, "Failed to stop previous managed connector");
        }
    }
    let local_target = listener_status.local_target;
    match deps
        .managed_connector
        .start(ManagedConnectorTarget {
            host_incarnation: host_incarnation.to_owned(),
            allocation_id: command.allocation_id.clone(),
            allocation_generation: command.allocation_generation,
            binding_revision: command.binding_revision,
            origin: origin.to_owned(),
            connector_token,
            local_target: local_target.clone(),
        })
        .await
    {
        Ok(status) => {
            let mut guard = shared.lock().expect("connector supervisor state lock");
            guard.set_tunnel_local_target(Some(local_target));
            Some(status)
        }
        Err(error) => {
            tracing::warn!(
                %error,
                allocation_id = %command.allocation_id,
                allocation_generation = command.allocation_generation,
                binding_revision = command.binding_revision,
                "Failed to start managed connector"
            );
            let _ = deps.restricted_listener.stop_tunnel().await;
            let mut guard = shared.lock().expect("connector supervisor state lock");
            guard.set_tunnel_local_target(None);
            guard.record_error(error.to_string());
            None
        }
    }
}

fn record_resume_reopen_failure(
    shared: &Arc<Mutex<SupervisorState>>,
    desired_revision: u64,
    command: &ConnectorCommand,
    origin: Option<&str>,
    error: impl Into<String>,
) {
    let mut guard = shared.lock().expect("connector supervisor state lock");
    guard.record_error(error);
    guard.command_fence.credential_binding = None;
    guard.set_tunnel_local_target(None);
    if let Some(origin) = origin {
        guard.record_tunnel_status(
            desired_revision,
            &command.allocation_id,
            command.allocation_generation,
            command.binding_revision,
            origin,
            None,
        );
    } else {
        guard.record_keep_status(desired_revision, command, RouteReadiness::Unavailable);
    }
    guard.command_fence.pending_ack = Some(make_simple_ack(
        command,
        ConnectorCommandAckOutcome::Unavailable,
    ));
}

fn record_run_outcome(
    shared: &Arc<Mutex<SupervisorState>>,
    desired_revision: u64,
    command: &ConnectorCommand,
    origin: &str,
    observed: Option<&ManagedConnectorStatus>,
) {
    let mut guard = shared.lock().expect("connector supervisor state lock");
    guard.record_tunnel_status(
        desired_revision,
        &command.allocation_id,
        command.allocation_generation,
        command.binding_revision,
        origin,
        observed,
    );
    let outcome = match guard.reported_public_readiness() {
        Some(RouteReadiness::Ready) => {
            guard.command_fence.credential_binding = Some((
                command.allocation_id.clone(),
                command.allocation_generation,
                command.binding_revision,
            ));
            ConnectorCommandAckOutcome::Ready
        }
        Some(RouteReadiness::Starting) => {
            guard.command_fence.credential_binding = Some((
                command.allocation_id.clone(),
                command.allocation_generation,
                command.binding_revision,
            ));
            ConnectorCommandAckOutcome::Starting
        }
        _ => {
            guard.command_fence.credential_binding = None;
            ConnectorCommandAckOutcome::Unavailable
        }
    };
    guard.command_fence.pending_ack = Some(make_simple_ack(command, outcome));
}

fn make_simple_ack(
    command: &ConnectorCommand,
    outcome: ConnectorCommandAckOutcome,
) -> ConnectorCommandAck {
    ConnectorCommandAck {
        protocol_version: CONNECTOR_COMMAND_FENCE_PROTOCOL_V1,
        action: command.action,
        command_epoch: command.command_epoch,
        allocation_id: command.allocation_id.clone(),
        allocation_generation: command.allocation_generation,
        binding_revision: command.binding_revision,
        host_incarnation: command.host_incarnation.clone(),
        lease_tag: command.lease_tag.clone(),
        outcome,
        admission_fenced: None,
        activity_generation: None,
        pending_count: None,
        active_count: None,
    }
}

/// Combine the admission-lock sample (if the listener owns an ingress authority)
/// with the registry's binding activities, strictly filtering to Tunnel work for
/// the exact `(allocation_id, binding_revision)`. Direct work never blocks drain.
fn sample_tunnel_activity(
    fenced_sample: Option<&RouteBindingActivity>,
    activities: &[RouteBindingActivity],
    allocation_id: &str,
    binding_revision: u64,
) -> (u64, u32, u32) {
    let mut act_gen = 0u64;
    let mut pending = 0u32;
    let mut active = 0u32;

    if let Some(sample) = fenced_sample {
        if sample.kind == RouteKind::Tunnel
            && sample.route_id == allocation_id
            && sample.binding_revision == binding_revision
        {
            act_gen = act_gen.max(sample.activity_generation);
            pending = pending.max(sample.pending_count);
            active = active.max(sample.active_count);
        }
    }

    for item in activities.iter().filter(|a| {
        a.kind == RouteKind::Tunnel
            && a.route_id == allocation_id
            && a.binding_revision == binding_revision
    }) {
        act_gen = act_gen.max(item.activity_generation);
        pending = pending.max(item.pending_count);
        active = active.max(item.active_count);
    }

    (act_gen, pending, active)
}
