//! Host -> Control authenticated endpoints:
//! - `POST /v1/connections/route-state`
//! - `POST /v1/connections/authorization-sync`
//! - `POST /v1/connections/redeem`

mod commands;
use commands::{report_tunnel_activities, sync_tunnel_state_from_host};
use std::sync::Arc;

use axum::extract::State;
use axum::http::{HeaderMap, HeaderName, HeaderValue};
use axum::response::{Json, Response};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::RelayAuthority;
use talos_types::computer_routes::{
    compute_lease_tag, AuthorizationSyncRequest, DesiredConnectorState, FencedBindingSnapshot,
    FencedDesiredTunnel, FencedHostContext, HostRouteStateRequest, HostRouteStateResponse,
    PublicForwarderKind, RedeemRouteGrantRequest, RouteBindingActivity, RouteKind, RouteReadiness,
    RouteStateRequestFenceHeaders, RouteStateResponseFenceHeaders, ServerDrainAckDecision,
    ServerDrainAckInput, HEADER_ROUTE_COMMAND_ACK, HEADER_ROUTE_COMMAND_FENCE_VERSION,
    HEADER_ROUTE_CONNECTOR_STATE,
};

use super::{single_header_value, PublishedHostState, RouteControl};
use crate::control::{LiveHostLease, RedeemGrantInput, SyncAuthorizationInput};
use crate::http::{no_store_success, ApiError, ConnAuth, ConnectionsServer};
use crate::provisioning::{
    DesiredHostTunnelState, HostActivityReport, HostDrainAck, HostReadinessReport,
    PublishReadinessOutcome, TunnelReadiness,
};
use crate::store::RouteBindingState;
use tokio_util::sync::CancellationToken;

fn require_published_incarnation(
    control: &RouteControl,
    node_id: &str,
    host_incarnation: &str,
) -> TalosResult<PublishedHostState> {
    let published = control.host_state_snapshot(node_id).ok_or_else(|| {
        TalosError::new(
            ErrorCode::Conflict,
            "Host route-state must be published before sync or redemption.",
        )
    })?;
    if published.host_incarnation != host_incarnation {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Host incarnation does not match published Host route-state.",
        ));
    }
    Ok(published)
}

fn attach_response_fence_headers(
    response: &mut Response,
    fence: &RouteStateResponseFenceHeaders,
) -> TalosResult<()> {
    for (name, value) in fence.encode_header_pairs().map_err(TalosError::from)? {
        let val = HeaderValue::from_str(&value)
            .map_err(|_| TalosError::internal("Invalid command-fence response header."))?;
        response
            .headers_mut()
            .insert(HeaderName::from_static(name), val);
    }
    Ok(())
}

pub(super) async fn route_state_handler(
    State(server): State<Arc<ConnectionsServer>>,
    ConnAuth(auth): ConnAuth,
    headers: HeaderMap,
    Json(req): Json<HostRouteStateRequest>,
) -> Result<Response, ApiError> {
    let control = server.route_control();
    req.validate().map_err(TalosError::from)?;
    let fence_req = RouteStateRequestFenceHeaders::from_raw_headers(
        single_header_value(&headers, HEADER_ROUTE_COMMAND_FENCE_VERSION)?,
        single_header_value(&headers, HEADER_ROUTE_COMMAND_ACK)?,
        single_header_value(&headers, HEADER_ROUTE_CONNECTOR_STATE)?,
    )
    .map_err(TalosError::from)?;
    let now = chrono::Utc::now().timestamp();

    if let Some(direct) = &req.direct_endpoint {
        if direct.host_key_ref != req.host_key_ref {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Direct endpoint hostKeyRef must match Host route-state hostKeyRef.",
            )
            .into());
        }
        if direct.expires_at <= now {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Direct endpoint publication must expire in the future.",
            )
            .into());
        }
    }

    // Serialize Host route-state publication with node lifecycle mutations (disable, rotate,
    // delete, unregister, re-register) so a concurrent cancellation cannot leave stale state.
    let (owner_user_id, lease_expires_at, fenced_old_incarnation, retired_direct) = {
        let _lifecycle = server.directory().lock_lifecycle(&auth.node_id).await;
        let (owner_user_id, lease_expires_at, lease_cancel) = server
            .directory()
            .authenticate_live_lease_in_memory(&auth)
            .await?;
        if control.public_forwarder() == PublicForwarderKind::Cloudflare
            && fence_req.protocol_version.is_none()
        {
            return Err(TalosError::new(
                ErrorCode::Conflict,
                "Command fence protocol version header is required for Cloudflare connector commands.",
            )
            .into());
        }

        let mut states = control.host_states.write().expect("host states lock");
        let existing = states.get(&auth.node_id).cloned();
        let prev = existing
            .as_ref()
            .filter(|state| !state.lease_cancel.is_cancelled())
            .cloned();
        let mut fenced_inc = None;
        let mut retired = None;

        let incarnation_cancel = match &prev {
            Some(prev) if prev.host_incarnation == req.host_incarnation => {
                prev.incarnation_cancel.clone()
            }
            _ => {
                if let Some(old) = &existing {
                    old.incarnation_cancel.cancel();
                }
                CancellationToken::new()
            }
        };

        if let Some(prev) = prev {
            if prev.host_incarnation != req.host_incarnation {
                fenced_inc = Some(prev.host_incarnation);
            } else if let Some(old_direct) = prev.direct_endpoint {
                match &req.direct_endpoint {
                    None => {
                        retired = Some((
                            req.host_incarnation.clone(),
                            old_direct.route_id,
                            old_direct.listener_revision,
                        ));
                    }
                    Some(new_direct) => {
                        if new_direct.route_id == old_direct.route_id
                            && new_direct.listener_revision < old_direct.listener_revision
                        {
                            return Err(TalosError::new(
                                ErrorCode::Conflict,
                                "Direct endpoint listenerRevision must not regress.",
                            )
                            .into());
                        }
                        if new_direct.route_id != old_direct.route_id
                            || new_direct.listener_revision > old_direct.listener_revision
                            || new_direct.origin != old_direct.origin
                            || new_direct.host_key_ref != old_direct.host_key_ref
                        {
                            retired = Some((
                                req.host_incarnation.clone(),
                                old_direct.route_id,
                                old_direct.listener_revision,
                            ));
                        }
                    }
                }
            }
        }

        let prev_tunnel_disconnected = states
            .get(&auth.node_id)
            .filter(|state| {
                !state.lease_cancel.is_cancelled() && state.host_incarnation == req.host_incarnation
            })
            .and_then(|state| state.tunnel_disconnected_rev);
        states.insert(
            auth.node_id.clone(),
            PublishedHostState {
                host_incarnation: req.host_incarnation.clone(),
                host_verification_key: req.host_verification_key.clone(),
                host_key_ref: req.host_key_ref.clone(),
                recovery_capable: req.recovery_capable,
                direct_endpoint: req.direct_endpoint.clone(),
                tunnel_disconnected_rev: prev_tunnel_disconnected,
                lease_cancel,
                incarnation_cancel,
            },
        );
        (owner_user_id, lease_expires_at, fenced_inc, retired)
    };

    if let Some(old_inc) = fenced_old_incarnation {
        control
            .authority()
            .invalidate_computer_incarnation(&auth.node_id, Some(&old_inc));
    }
    if let Some((inc, old_route_id, old_rev)) = retired_direct {
        control.authority().retire_binding_revision(
            &auth.node_id,
            &inc,
            &old_route_id,
            RouteKind::Direct,
            old_rev,
        );
    }

    let (desired_revision, desired_connector, fence_resp) =
        sync_tunnel_state_from_host(&server, &control, &auth, &owner_user_id, &req, &fence_req)
            .await?;

    let response = HostRouteStateResponse {
        authority_epoch: control.authority_epoch(),
        deployment_revision: control.deployment_revision(),
        desired_revision,
        public_forwarder: control.public_forwarder(),
        desired_connector,
        lease_expires_at,
    };
    response.validate().map_err(TalosError::from)?;
    let mut http_response = no_store_success(response);
    attach_response_fence_headers(&mut http_response, &fence_resp)?;
    Ok(http_response)
}

pub(super) async fn authorization_sync_handler(
    State(server): State<Arc<ConnectionsServer>>,
    ConnAuth(auth): ConnAuth,
    Json(req): Json<AuthorizationSyncRequest>,
) -> Result<Response, ApiError> {
    let control = server.route_control();
    req.validate().map_err(TalosError::from)?;
    let (owner_user_id, lease_expires_at, lease_cancel) = server
        .directory()
        .authenticate_live_lease_in_memory(&auth)
        .await?;

    let published = require_published_incarnation(&control, &auth.node_id, &req.host_incarnation)?;

    if !req.activities.is_empty() {
        report_tunnel_activities(&control, &owner_user_id, &auth.node_id, &req.activities).await?;
    }

    if control.public_forwarder() == PublicForwarderKind::Cloudflare
        && req
            .covered_decisions
            .iter()
            .any(|d| d.route_kind == RouteKind::Tunnel)
    {
        if let Some(mgr) = control.tunnel_lifecycle() {
            let node_lock = mgr.node_lock(&auth.node_id);
            let _node_guard = node_lock.lock().await;
            if lease_cancel.is_cancelled() {
                return Err(TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Computer lease has been cancelled.",
                )
                .into());
            }
            let current_published =
                require_published_incarnation(&control, &auth.node_id, &req.host_incarnation)?;
            if current_published.lease_cancel.is_cancelled() {
                return Err(TalosError::new(
                    ErrorCode::Conflict,
                    "Sync hostIncarnation does not match published Host route-state.",
                )
                .into());
            }
            let readiness = mgr
                .describe_binding(&owner_user_id, &auth.node_id, false)
                .await?;
            let stored_binding = if matches!(readiness, TunnelReadiness::Unavailable) {
                server
                    .directory()
                    .store()
                    .get_route_binding(&auth.node_id)
                    .await?
            } else {
                None
            };
            let inc = current_published.host_incarnation.as_str();
            let fence_dc = |route_id: &str, rev: u64| {
                control.authority().fence_binding_disconnect(
                    &auth.node_id,
                    inc,
                    route_id,
                    RouteKind::Tunnel,
                    rev,
                );
            };
            let retire_rev = |route_id: &str, rev: u64| {
                control.authority().retire_binding_revision(
                    &auth.node_id,
                    inc,
                    route_id,
                    RouteKind::Tunnel,
                    rev,
                );
            };
            for dec in req
                .covered_decisions
                .iter()
                .filter(|d| d.route_kind == RouteKind::Tunnel)
            {
                match &readiness {
                    TunnelReadiness::Ready {
                        revision,
                        allocation_id,
                        connector_incarnation,
                        ..
                    } if allocation_id == &dec.route_id
                        && *revision == dec.binding_revision
                        && connector_incarnation == inc =>
                    {
                        if current_published.tunnel_disconnected_rev == Some(*revision) {
                            fence_dc(&dec.route_id, dec.binding_revision);
                        }
                    }
                    TunnelReadiness::Ready {
                        revision,
                        allocation_id,
                        ..
                    }
                    | TunnelReadiness::Starting {
                        revision,
                        allocation_id,
                        ..
                    } if allocation_id == &dec.route_id && *revision == dec.binding_revision => {
                        fence_dc(&dec.route_id, dec.binding_revision);
                    }
                    TunnelReadiness::Unavailable
                        if stored_binding.as_ref().is_some_and(|b| {
                            b.owner_user_id == owner_user_id
                                && b.state == RouteBindingState::Ready
                                && b.disconnected_since.is_some()
                                && b.allocation_id == dec.route_id
                                && b.revision == dec.binding_revision
                        }) =>
                    {
                        fence_dc(&dec.route_id, dec.binding_revision);
                    }
                    TunnelReadiness::Draining { revision, .. } => {
                        let retired = dec.binding_revision != *revision
                            || !server
                                .directory()
                                .store()
                                .awaiting_planned_drain(&auth.node_id, *revision)
                                .await?
                            || control
                                .commands
                                .lock()
                                .expect("connector commands")
                                .is_binding_retired(
                                    &control.authority_epoch(),
                                    &auth.node_id,
                                    &dec.route_id,
                                    dec.binding_revision,
                                );
                        if retired {
                            retire_rev(&dec.route_id, (*revision).max(dec.binding_revision));
                        }
                    }
                    _ => retire_rev(&dec.route_id, dec.binding_revision),
                }
            }
        }
    }

    if lease_cancel.is_cancelled() || published.lease_cancel.is_cancelled() {
        return Err(TalosError::new(
            ErrorCode::Unauthenticated,
            "Computer lease has been cancelled.",
        )
        .into());
    }

    let response = control
        .authority()
        .sync_authorization(SyncAuthorizationInput {
            host_lease: LiveHostLease {
                computer_id: auth.node_id,
                owner_user_id,
                host_incarnation: published.host_incarnation,
                lease_expires_at,
            },
            request: req,
        })
        .map_err(TalosError::from)?;
    Ok(no_store_success(response))
}

pub(super) async fn redeem_grant_handler(
    State(server): State<Arc<ConnectionsServer>>,
    ConnAuth(auth): ConnAuth,
    headers: HeaderMap,
    Json(req): Json<RedeemRouteGrantRequest>,
) -> Result<Response, ApiError> {
    let control = server.route_control();
    req.validate().map_err(TalosError::from)?;

    // Serialize redemption with node lifecycle mutations and (for Tunnel) Tunnel node_lock
    // in strict lock order: directory.lock_lifecycle -> mgr.node_lock.
    let _lifecycle = server.directory().lock_lifecycle(&auth.node_id).await;
    let tunnel_lock = (req.route_kind == RouteKind::Tunnel)
        .then(|| {
            control
                .tunnel_lifecycle()
                .map(|m| m.node_lock(&auth.node_id))
        })
        .flatten();
    let _tunnel_guard = match tunnel_lock.as_ref() {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };

    let (owner_user_id, lease_expires_at, lease_cancel) = server
        .directory()
        .authenticate_live_lease_in_memory(&auth)
        .await?;

    let published = require_published_incarnation(&control, &auth.node_id, &req.host_incarnation)?;

    let current_route = control
        .resolve_active_alternate_binding(
            &owner_user_id,
            &auth.node_id,
            &published.host_incarnation,
            lease_expires_at,
            &req.route_id,
            req.route_kind,
        )
        .await?;
    if req.route_kind == RouteKind::Tunnel && current_route.is_none() {
        let same_binding = server
            .directory()
            .store()
            .get_route_binding(&auth.node_id)
            .await?
            .filter(|b| {
                b.owner_user_id == owner_user_id
                    && b.allocation_id == req.route_id
                    && b.revision == req.binding_revision
            });
        match same_binding.map(|b| b.state) {
            Some(RouteBindingState::Draining)
                if server
                    .directory()
                    .store()
                    .awaiting_planned_drain(&auth.node_id, req.binding_revision)
                    .await?
                    && !control
                        .commands
                        .lock()
                        .expect("connector commands")
                        .is_binding_retired(
                            &control.authority_epoch(),
                            &auth.node_id,
                            &req.route_id,
                            req.binding_revision,
                        ) => {}
            Some(
                RouteBindingState::Provisioning
                | RouteBindingState::Starting
                | RouteBindingState::Ready,
            ) => {
                control.authority().fence_binding_disconnect(
                    &auth.node_id,
                    &published.host_incarnation,
                    &req.route_id,
                    RouteKind::Tunnel,
                    req.binding_revision,
                );
            }
            _ => {
                control.authority().retire_binding_revision(
                    &auth.node_id,
                    &published.host_incarnation,
                    &req.route_id,
                    RouteKind::Tunnel,
                    req.binding_revision,
                );
            }
        }
    }

    if lease_cancel.is_cancelled() || published.lease_cancel.is_cancelled() {
        return Err(TalosError::new(
            ErrorCode::Unauthenticated,
            "Computer lease has been cancelled.",
        )
        .into());
    }

    let mut response = control
        .authority()
        .redeem_grant(RedeemGrantInput {
            lease_hash: crate::control::sha256_bytes(auth.token.as_bytes()),
            host_lease: LiveHostLease {
                computer_id: auth.node_id,
                owner_user_id,
                host_incarnation: published.host_incarnation,
                lease_expires_at,
            },
            current_route,
            request: req,
        })
        .map_err(TalosError::from)?;
    if headers
        .get("x-talos-actor-profile")
        .and_then(|value| value.to_str().ok())
        != Some("1")
    {
        response.actor_profile = None;
    }
    Ok(no_store_success(response))
}
