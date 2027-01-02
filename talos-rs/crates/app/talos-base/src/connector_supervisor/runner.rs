//! Bounded HTTPS pull, heartbeat-hint, wake and desired-state reconciliation
//! loop for [`super::ConnectorSupervisor`].

use std::sync::{Arc, Mutex};
use std::time::Duration;

use talos_error::{ErrorCode, TalosError};
use talos_types::computer_routes::{
    compute_lease_tag, HostRouteStateRequest, PublicForwarderKind, RouteBindingActivity, RouteKind,
    RouteReadiness, RouteStateRequestFenceHeaders,
};
use tokio::sync::{watch, Notify};
use tokio::time::{sleep, sleep_until};
use tokio_util::sync::CancellationToken;

use crate::connections_session::ConnectionLeaseUpdate;
use crate::remote_sessions::HostAuthorityContext;

use super::command_fence::apply_response_with_fence;
use super::command_fence_exec::execute_fenced_transition;
use super::state::{
    has_blocking_tunnel_activity, remaining_lease_duration, AppliedResponseOutcome,
    DesiredStateTransition, LeaseSyncResult, RejectionReason, SupervisorSnapshot, SupervisorState,
};
use super::{
    ConnectorHealth, ConnectorSupervisorConfig, ConnectorSupervisorDeps, ManagedConnectorTarget,
    TunnelListenerTarget,
};

pub(crate) async fn run_supervisor_loop(
    config: ConnectorSupervisorConfig,
    mut leases: watch::Receiver<Option<ConnectionLeaseUpdate>>,
    deps: ConnectorSupervisorDeps,
    shared: Arc<Mutex<SupervisorState>>,
    snapshot_tx: watch::Sender<SupervisorSnapshot>,
    trigger: Arc<Notify>,
    stop: CancellationToken,
) {
    let mut consecutive_failures: u32 = 0;
    let mut follow_up_publish_needed = false;

    loop {
        if stop.is_cancelled() {
            break;
        }

        let current_lease = leases.borrow_and_update().clone();
        let now_unix = deps.clock.now_unix_secs();
        let sync_result = {
            let mut guard = shared.lock().expect("connector supervisor state lock");
            guard.sync_lease(current_lease.as_ref(), now_unix, config.clock_uncertainty)
        };

        match sync_result {
            LeaseSyncResult::NoLease => {
                publish_snapshot(&shared, &snapshot_tx);
                tokio::select! {
                    biased;
                    _ = stop.cancelled() => break,
                    changed = leases.changed() => {
                        if changed.is_err() {
                            break;
                        }
                    }
                    _ = trigger.notified() => {}
                }
                continue;
            }
            LeaseSyncResult::LostOrExpired => {
                deps.activity_source.on_lease_invalidated();
                teardown_all(&deps).await;
                consecutive_failures = 0;
                follow_up_publish_needed = false;
                publish_snapshot(&shared, &snapshot_tx);
                if !wait_for_lease_change(&mut leases, &stop).await {
                    break;
                }
                continue;
            }
            LeaseSyncResult::Replaced => {
                deps.activity_source.on_lease_invalidated();
                teardown_all(&deps).await;
                consecutive_failures = 0;
                follow_up_publish_needed = false;
                publish_snapshot(&shared, &snapshot_tx);
            }
            LeaseSyncResult::Acquired => {
                consecutive_failures = 0;
                follow_up_publish_needed = false;
            }
            LeaseSyncResult::Renewed => {}
        }

        let Some(lease) = current_lease else {
            continue;
        };

        let (
            host_incarnation,
            effective_expires_at,
            prev_readiness,
            prev_ack,
            prev_command_ack,
            active_tunnel_binding,
            wake_generation,
        ) = {
            let mut guard = shared.lock().expect("connector supervisor state lock");
            let _ = guard.take_immediate_pull_reason();
            (
                guard.host_incarnation().map(ToOwned::to_owned),
                guard
                    .effective_lease_expires_at()
                    .unwrap_or(lease.lease_expires_at),
                guard.reported_public_readiness(),
                guard.acknowledged_desired_revision(),
                guard.pending_command_ack(),
                guard.active_tunnel_binding(),
                guard.wake_generation,
            )
        };

        let Some(host_incarnation) = host_incarnation else {
            continue;
        };

        let now_unix = deps.clock.now_unix_secs();
        let Some(remaining_lease) =
            remaining_lease_duration(effective_expires_at, now_unix, config.clock_uncertainty)
        else {
            deps.activity_source.on_lease_invalidated();
            {
                let mut guard = shared.lock().expect("connector supervisor state lock");
                guard.invalidate_current_lease();
            }
            teardown_all(&deps).await;
            publish_snapshot(&shared, &snapshot_tx);
            if !wait_for_lease_change(&mut leases, &stop).await {
                break;
            }
            continue;
        };

        if config.keep_restricted_listener_for_direct {
            if let Err(error) = deps
                .restricted_listener
                .ensure_running(&host_incarnation, effective_expires_at)
                .await
            {
                tracing::warn!(%error, "Failed to ensure restricted listener for LAN Direct");
            }
        }

        let direct_endpoint = deps
            .restricted_listener
            .status()
            .await
            .and_then(|status| status.direct_endpoint)
            .filter(|direct| direct.expires_at > now_unix && direct.validate().is_ok());

        let activities =
            collect_reported_activities(&config, &deps, active_tunnel_binding.as_ref()).await;

        let current_lease_tag = compute_lease_tag(&lease.auth.node_id, &lease.auth.token);
        let fence_enabled = config.command_fence_enabled || config.require_command_fence;
        let fence_request_headers =
            if config.public_forwarder == PublicForwarderKind::Cloudflare && fence_enabled {
                let connector_status = deps.managed_connector.status().await;
                let mut guard = shared.lock().expect("connector supervisor state lock");
                if config.require_command_fence {
                    guard.recheck_ready(connector_status.as_ref());
                }
                guard.command_fence.build_request_headers(
                    &host_incarnation,
                    &current_lease_tag,
                    connector_status.as_ref(),
                )
            } else {
                RouteStateRequestFenceHeaders::default()
            };

        let request = HostRouteStateRequest {
            host_incarnation: host_incarnation.clone(),
            host_verification_key: config.host_verification_key.clone(),
            host_key_ref: config.host_key_ref.clone(),
            recovery_capable: config.recovery_capable,
            direct_endpoint,
            reported_public_readiness: shared
                .lock()
                .expect("connector supervisor state lock")
                .reported_public_readiness(),
            acknowledged_desired_revision: prev_ack,
            activities,
        };

        let pull_budget = config.pull_timeout.min(remaining_lease);
        let pull_result = tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            changed = leases.changed() => {
                // Cancel in-flight pull immediately when lease watch changes so
                // a stale reply can never be applied after lease loss/rotation.
                if changed.is_err() {
                    deps.activity_source.on_lease_invalidated();
                    break;
                }
                continue;
            }
            result = tokio::time::timeout(
                pull_budget,
                deps.pull_client.exchange_route_state_with_fence(
                    &lease.auth,
                    request,
                    fence_request_headers,
                ),
            ) => result,
        };

        let mut lease_invalidated = false;
        let mut next_follow_up = false;

        match pull_result {
            Ok(Ok((response, response_fence))) => {
                let apply_now = deps.clock.now_unix_secs();
                let outcome = {
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    // A pre-suspend pull cannot satisfy the wake freshness fence.
                    if guard.wake_generation != wake_generation {
                        continue;
                    }
                    guard.clear_error();
                    apply_response_with_fence(
                        &mut guard,
                        response,
                        response_fence,
                        &host_incarnation,
                        &current_lease_tag,
                        fence_enabled,
                        config.require_command_fence,
                        apply_now,
                        config.clock_uncertainty,
                    )
                };

                match outcome {
                    AppliedResponseOutcome::Rejected(reason) => {
                        consecutive_failures = 0;
                        tracing::warn!(?reason, "Rejected route-state response");
                        match reason {
                            RejectionReason::ConflictingPublicForwarder { .. }
                            | RejectionReason::CommandFenceDowngrade
                            | RejectionReason::MissingRequiredCommandFence
                            | RejectionReason::ExpiredLeaseInResponse => {
                                deps.activity_source.on_lease_invalidated();
                                {
                                    let mut guard =
                                        shared.lock().expect("connector supervisor state lock");
                                    guard.invalidate_current_lease();
                                }
                                teardown_all(&deps).await;
                                lease_invalidated = true;
                            }
                            RejectionReason::InvalidResponseShape(_)
                            | RejectionReason::StaleDeploymentRevision { .. }
                            | RejectionReason::StaleDesiredRevision { .. }
                            | RejectionReason::StaleAllocationGeneration { .. }
                            | RejectionReason::DrainedGenerationResurrection { .. }
                            | RejectionReason::StaleOwnership
                            | RejectionReason::CommandIdentityMismatch
                            | RejectionReason::StaleCommandEpoch { .. }
                            | RejectionReason::RetiredBindingRevision { .. } => {}
                        }
                    }
                    AppliedResponseOutcome::Apply(transition) => {
                        consecutive_failures = 0;
                        let clipped_expires_at = {
                            let mut guard = shared.lock().expect("connector supervisor state lock");
                            if guard.wake_generation != wake_generation
                                || guard.host_incarnation() != Some(host_incarnation.as_str())
                            {
                                continue;
                            }
                            guard.clear_wake_pending();
                            let clipped = guard
                                .effective_lease_expires_at()
                                .unwrap_or(lease.lease_expires_at)
                                .min(lease.lease_expires_at);
                            let authority = guard
                                .authority_epoch()
                                .zip(guard.deployment_revision())
                                .map(|(epoch, deployment_revision)| HostAuthorityContext {
                                    computer_id: lease.auth.node_id.clone(),
                                    host_incarnation: host_incarnation.clone(),
                                    authority_epoch: epoch.to_owned(),
                                    deployment_revision,
                                    lease: Some(ConnectionLeaseUpdate {
                                        auth: lease.auth.clone(),
                                        owner_user_id: lease.owner_user_id.clone(),
                                        lease_expires_at: clipped,
                                    }),
                                });
                            // Serialize authority publication with the synchronous wake fence.
                            if let Some(authority) = authority {
                                deps.activity_source.on_authority_accepted(authority);
                            }
                            clipped
                        };
                        execute_transition(
                            &config,
                            &deps,
                            &shared,
                            &host_incarnation,
                            clipped_expires_at,
                            transition,
                        )
                        .await;

                        let (new_readiness, new_ack) = {
                            let guard = shared.lock().expect("connector supervisor state lock");
                            (
                                guard.reported_public_readiness(),
                                guard.acknowledged_desired_revision(),
                            )
                        };
                        if !follow_up_publish_needed
                            && (new_readiness != prev_readiness || new_ack != prev_ack)
                        {
                            next_follow_up = true;
                        }
                    }
                    AppliedResponseOutcome::ApplyFenced(fenced_transition) => {
                        let clipped_expires_at = {
                            let mut guard = shared.lock().expect("connector supervisor state lock");
                            if guard.wake_generation != wake_generation
                                || guard.host_incarnation() != Some(host_incarnation.as_str())
                            {
                                continue;
                            }
                            guard.clear_wake_pending();
                            let clipped = guard
                                .effective_lease_expires_at()
                                .unwrap_or(lease.lease_expires_at)
                                .min(lease.lease_expires_at);
                            let authority = guard
                                .authority_epoch()
                                .zip(guard.deployment_revision())
                                .map(|(epoch, deployment_revision)| HostAuthorityContext {
                                    computer_id: lease.auth.node_id.clone(),
                                    host_incarnation: host_incarnation.clone(),
                                    authority_epoch: epoch.to_owned(),
                                    deployment_revision,
                                    lease: Some(ConnectionLeaseUpdate {
                                        auth: lease.auth.clone(),
                                        owner_user_id: lease.owner_user_id.clone(),
                                        lease_expires_at: clipped,
                                    }),
                                });
                            if let Some(authority) = authority {
                                deps.activity_source.on_authority_accepted(authority);
                            }
                            clipped
                        };
                        let retry_needed = execute_fenced_transition(
                            &config,
                            &deps,
                            &shared,
                            &host_incarnation,
                            clipped_expires_at,
                            fenced_transition,
                        )
                        .await;
                        if retry_needed {
                            consecutive_failures = consecutive_failures.saturating_add(1);
                        } else {
                            consecutive_failures = 0;
                        }

                        let (new_readiness, new_ack, new_command_ack) = {
                            let guard = shared.lock().expect("connector supervisor state lock");
                            (
                                guard.reported_public_readiness(),
                                guard.acknowledged_desired_revision(),
                                guard.pending_command_ack(),
                            )
                        };
                        let ack_changed =
                            new_command_ack.is_some() && new_command_ack != prev_command_ack;
                        if ack_changed
                            || (!follow_up_publish_needed
                                && (new_readiness != prev_readiness || new_ack != prev_ack))
                        {
                            next_follow_up = true;
                        }
                    }
                }
            }
            Ok(Err(error)) if is_lease_or_auth_failure(&error) => {
                tracing::warn!(%error, "Route-state pull failed with lease/auth rejection; failing closed");
                deps.activity_source.on_lease_invalidated();
                {
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    guard.record_error(error.to_string());
                    guard.invalidate_current_lease();
                }
                teardown_all(&deps).await;
                lease_invalidated = true;
            }
            Ok(Err(error)) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                tracing::warn!(%error, consecutive_failures, "Transient route-state pull error");
                let mut guard = shared.lock().expect("connector supervisor state lock");
                guard.record_error(error.to_string());
            }
            Err(_) => {
                consecutive_failures = consecutive_failures.saturating_add(1);
                tracing::warn!(
                    timeout_ms = pull_budget.as_millis() as u64,
                    consecutive_failures,
                    "Bounded route-state pull timed out"
                );
                let mut guard = shared.lock().expect("connector supervisor state lock");
                guard.record_error("Bounded route-state pull timed out.");
            }
        }

        follow_up_publish_needed = next_follow_up;
        publish_snapshot(&shared, &snapshot_tx);

        if lease_invalidated {
            if !wait_for_lease_change(&mut leases, &stop).await {
                break;
            }
            continue;
        }

        if follow_up_publish_needed {
            continue;
        }

        let immediate = {
            let mut guard = shared.lock().expect("connector supervisor state lock");
            guard.take_immediate_pull_reason()
        };
        if immediate {
            continue;
        }

        let now_unix = deps.clock.now_unix_secs();
        let current_effective_expiry = {
            let guard = shared.lock().expect("connector supervisor state lock");
            guard
                .effective_lease_expires_at()
                .unwrap_or(effective_expires_at)
        };
        let Some(remaining_after) =
            remaining_lease_duration(current_effective_expiry, now_unix, config.clock_uncertainty)
        else {
            deps.activity_source.on_lease_invalidated();
            {
                let mut guard = shared.lock().expect("connector supervisor state lock");
                guard.invalidate_current_lease();
            }
            teardown_all(&deps).await;
            publish_snapshot(&shared, &snapshot_tx);
            if !wait_for_lease_change(&mut leases, &stop).await {
                break;
            }
            continue;
        };

        let lease_deadline = deps.clock.now_monotonic() + remaining_after;
        let is_draining = {
            let guard = shared.lock().expect("connector supervisor state lock");
            guard.reported_public_readiness() == Some(RouteReadiness::Draining)
        };
        let wait_duration = if consecutive_failures > 0 {
            compute_backoff(
                config.retry_backoff,
                config.max_retry_backoff,
                consecutive_failures,
            )
        } else if is_draining {
            config.retry_backoff.min(config.pull_interval)
        } else {
            config.pull_interval
        };

        tokio::select! {
            biased;
            _ = stop.cancelled() => break,
            _ = sleep_until(lease_deadline) => {
                deps.activity_source.on_lease_invalidated();
                {
                    let mut guard = shared.lock().expect("connector supervisor state lock");
                    guard.invalidate_current_lease();
                }
                teardown_all(&deps).await;
                publish_snapshot(&shared, &snapshot_tx);
                if !wait_for_lease_change(&mut leases, &stop).await {
                    break;
                }
            }
            changed = leases.changed() => {
                if changed.is_err() {
                    break;
                }
            }
            _ = trigger.notified() => {}
            _ = sleep(wait_duration) => {}
        }
    }

    deps.activity_source.on_lease_invalidated();
    teardown_all(&deps).await;
    {
        let mut guard = shared.lock().expect("connector supervisor state lock");
        guard.clear_lease();
    }
    publish_snapshot(&shared, &snapshot_tx);
}

async fn execute_transition(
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

async fn wait_for_lease_change(
    leases: &mut watch::Receiver<Option<ConnectionLeaseUpdate>>,
    stop: &CancellationToken,
) -> bool {
    tokio::select! {
        biased;
        _ = stop.cancelled() => false,
        changed = leases.changed() => changed.is_ok(),
    }
}

async fn teardown_all(deps: &ConnectorSupervisorDeps) {
    if let Err(error) = deps.managed_connector.stop().await {
        tracing::warn!(%error, "Failed to stop managed connector during teardown");
    }
    if let Err(error) = deps.restricted_listener.stop().await {
        tracing::warn!(%error, "Failed to stop restricted listener during teardown");
    }
}

fn publish_snapshot(
    shared: &Arc<Mutex<SupervisorState>>,
    snapshot_tx: &watch::Sender<SupervisorSnapshot>,
) {
    let snapshot = {
        let guard = shared.lock().expect("connector supervisor state lock");
        guard.snapshot()
    };
    snapshot_tx.send_replace(snapshot);
}

fn is_lease_or_auth_failure(error: &TalosError) -> bool {
    matches!(
        error.error_code(),
        ErrorCode::Unauthenticated | ErrorCode::PermissionDenied | ErrorCode::ResourceExpired
    )
}

fn compute_backoff(base: Duration, max: Duration, failures: u32) -> Duration {
    let shift = failures.saturating_sub(1).min(8);
    let multiplier = 1_u32 << shift;
    base.saturating_mul(multiplier).min(max)
}

/// Collect bounded per-binding activities, ensuring a real authoritative zero
/// snapshot for the current Tunnel binding is included after all sessions are
/// released (never synthesizing a zero) and preferring the exact current Tunnel
/// binding over truncation.
async fn collect_reported_activities(
    config: &ConnectorSupervisorConfig,
    deps: &ConnectorSupervisorDeps,
    active_tunnel: Option<&(String, u64)>,
) -> Vec<RouteBindingActivity> {
    let mut activities = deps.activity_source.binding_activities();
    if let Some((alloc_id, rev)) = active_tunnel {
        let has_current = activities.iter().any(|a| {
            a.kind == RouteKind::Tunnel && a.route_id == *alloc_id && a.binding_revision == *rev
        });
        if !has_current {
            if let Ok(Some(snapshot)) = deps
                .restricted_listener
                .tunnel_binding_activity(alloc_id, *rev)
                .await
            {
                if snapshot.kind == RouteKind::Tunnel
                    && snapshot.route_id == *alloc_id
                    && snapshot.binding_revision == *rev
                    && snapshot.validate().is_ok()
                {
                    activities.push(snapshot);
                }
            }
        }
        if config.max_reported_activities > 0 && activities.len() > config.max_reported_activities {
            if let Some(pos) = activities.iter().position(|a| {
                a.kind == RouteKind::Tunnel && a.route_id == *alloc_id && a.binding_revision == *rev
            }) {
                activities.swap(0, pos);
            }
        }
    }
    if activities.len() > config.max_reported_activities {
        activities.truncate(config.max_reported_activities);
    }
    activities
}
