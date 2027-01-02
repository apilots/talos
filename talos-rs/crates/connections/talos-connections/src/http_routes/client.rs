//! Client -> Control authenticated endpoints:
//! - `POST /v1/connections/route-readiness`
//! - `POST /v1/computers/{id}/resolve`
//! - `POST /v1/computers/{id}/demand`
//! - `DELETE /v1/computers/{id}/demand/{demandId}`
//! - `POST /v1/computers/{id}/grants`

use std::collections::HashSet;
use std::sync::Arc;

use axum::extract::{Path, Query, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Json, Response};
use serde::Deserialize;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::RelayAuthority;
use talos_types::computer_routes::{
    AcquireRouteDemandRequest, AcquireRouteDemandResponse, ComputerRouteReadinessSummary,
    IssueRouteGrantRequest, PublicForwarderKind, PublicRouteState, ReleaseRouteDemandResponse,
    ResolveComputerRouteRequest, ResolveComputerRouteResponse, RouteEndpointDescriptor, RouteKind,
    RouteReadiness, RouteReadinessRequest, RouteReadinessResponse, LAN_DIRECT_PROTOCOL_V1,
    MAX_ROUTE_DESCRIPTOR_CACHE_SECS,
};
use talos_types::NodeStatus;

use super::{
    map_tunnel_readiness, pilot_operations, single_header_value, RouteControl, HEADER_DEVICE_KEY_ID,
};
use crate::control::{IssueGrantInput, LiveHostLease};
use crate::http::{
    actor_from_identity, no_store_success, ApiError, AuthIdentity, ConnectionsServer,
};
use crate::provisioning::{
    DemandRequest, ReleaseDemandOutcome, ReleaseDemandRequest, TunnelReadiness,
};

fn require_route_control(server: &ConnectionsServer) -> TalosResult<Arc<RouteControl>> {
    server.route_control().ok_or_else(|| {
        TalosError::new(
            ErrorCode::ResourceNotFound,
            "Computer route control endpoints are not enabled.",
        )
    })
}

pub(super) async fn route_readiness_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
    Json(req): Json<RouteReadinessRequest>,
) -> Result<Response, ApiError> {
    let control = require_route_control(&server)?;
    req.validate().map_err(TalosError::from)?;
    let _ = control.verify_live_proof(&server, &headers, &identity)?;
    let actor = actor_from_identity(identity);
    let reads =
        if single_header_value(&headers, talos_types::computer_routes::HEADER_SESSION_READS)?
            == Some(talos_types::computer_routes::SESSION_READS_VERSION)
        {
            talos_types::RouteOperation::SESSION_READS.to_vec()
        } else {
            pilot_operations()
        };
    let lan_requested = req.lan_direct_version == Some(LAN_DIRECT_PROTOCOL_V1);
    let now = chrono::Utc::now().timestamp();
    let mut seen = HashSet::with_capacity(req.computer_ids.len());
    let mut items = Vec::with_capacity(req.computer_ids.len());

    for computer_id in req.computer_ids {
        if computer_id.trim().is_empty() || !seen.insert(computer_id.clone()) {
            continue;
        }
        let Some(snapshot) = server
            .directory()
            .authorized_node_snapshot(&actor, &computer_id)
            .await?
        else {
            // Never expose unknown or other-account Computers.
            continue;
        };
        if snapshot.status != NodeStatus::Enabled || !snapshot.healthy_and_recent {
            items.push(ComputerRouteReadinessSummary {
                computer_id,
                public_forwarder: control.public_forwarder(),
                public_readiness: RouteReadiness::Unavailable,
                direct_available: false,
                supported_operations: reads.clone(),
            });
            continue;
        }
        let live_lease = server
            .directory()
            .demand_lease(&computer_id, &actor.user_id)
            .await;
        let native_attachment =
            if control.public_forwarder() == PublicForwarderKind::Native && live_lease.is_some() {
                match crate::control::device_proof::native_attachment(&server, &actor, &computer_id)
                    .await
                {
                    Ok(attachment) => attachment,
                    Err(err)
                        if matches!(
                            err.error_code(),
                            ErrorCode::ServiceUnavailable | ErrorCode::ResourceNotFound
                        ) =>
                    {
                        None
                    }
                    Err(err) => return Err(err.into()),
                }
            } else {
                None
            };
        let host_state = control.host_state_snapshot(&computer_id);

        let public_readiness = match control.public_forwarder() {
            PublicForwarderKind::Native => {
                let published_valid = host_state
                    .as_ref()
                    .is_none_or(|s| !s.host_incarnation.trim().is_empty());
                if live_lease
                    .as_ref()
                    .is_some_and(|(_, cancel)| !cancel.is_cancelled())
                    && native_attachment.as_ref().is_some_and(|att| att.active())
                    && published_valid
                {
                    RouteReadiness::Ready
                } else {
                    RouteReadiness::Unavailable
                }
            }
            PublicForwarderKind::Cloudflare => match control.tunnel_lifecycle() {
                None => RouteReadiness::Unavailable,
                Some(mgr) => {
                    let readiness = mgr
                        .describe_binding(&actor.user_id, &computer_id, live_lease.is_some())
                        .await?;
                    match readiness {
                        TunnelReadiness::Ready {
                            revision,
                            connector_incarnation,
                            ..
                        } => {
                            if live_lease.is_some()
                                && host_state.as_ref().is_some_and(|s| {
                                    s.host_incarnation == connector_incarnation
                                        && s.tunnel_disconnected_rev != Some(revision)
                                })
                            {
                                RouteReadiness::Ready
                            } else {
                                RouteReadiness::Unavailable
                            }
                        }
                        other => map_tunnel_readiness(&other),
                    }
                }
            },
        };

        let direct_available = lan_requested
            && live_lease.is_some()
            && host_state
                .as_ref()
                .and_then(|s| s.direct_endpoint.as_ref())
                .is_some_and(|d| d.expires_at > now);

        items.push(ComputerRouteReadinessSummary {
            computer_id,
            public_forwarder: control.public_forwarder(),
            public_readiness,
            direct_available,
            supported_operations: reads.clone(),
        });
    }

    let response = RouteReadinessResponse { items };
    response.validate().map_err(TalosError::from)?;
    Ok(no_store_success(response))
}

pub(super) async fn resolve_route_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
    Path(node_id): Path<String>,
    Json(req): Json<ResolveComputerRouteRequest>,
) -> Result<Response, ApiError> {
    let control = require_route_control(&server)?;
    req.validate().map_err(TalosError::from)?;
    let (proof, _) = control.verify_live_proof(&server, &headers, &identity)?;
    let actor = actor_from_identity(identity.clone());
    server
        .directory()
        .authorize_target(&actor, &node_id)
        .await?;
    let automatic = req.device_key_id.starts_with(super::devices::AUTO_PREFIX);
    if automatic {
        control
            .register_device(
                &server,
                &headers,
                &actor.user_id,
                &node_id,
                &req.device_key_id,
                &proof,
            )
            .await?;
    }
    let (_, proof_expires_at) = control
        .verify_user_proof_and_device(&server, &headers, &identity, &req.device_key_id)
        .await?;
    let healthy_and_recent = server
        .directory()
        .authorized_node_snapshot(&actor, &node_id)
        .await?
        .is_some_and(|s| s.healthy_and_recent);

    let now = chrono::Utc::now().timestamp();
    let max_resolve_expiry = now
        .saturating_add(MAX_ROUTE_DESCRIPTOR_CACHE_SECS)
        .min(proof_expires_at);
    if max_resolve_expiry <= now {
        return Err(TalosError::new(
            ErrorCode::Unauthenticated,
            "Authentication proof has expired.",
        )
        .into());
    }

    let live_lease = if healthy_and_recent {
        server
            .directory()
            .demand_lease(&node_id, &actor.user_id)
            .await
    } else {
        None
    };
    let live_lease_expires = live_lease.as_ref().map(|(exp, _)| *exp);
    let native_attachment =
        if control.public_forwarder() == PublicForwarderKind::Native && live_lease.is_some() {
            crate::control::device_proof::native_attachment(&server, &actor, &node_id).await?
        } else {
            None
        };
    let host_state = healthy_and_recent
        .then(|| control.host_state_snapshot(&node_id))
        .flatten();

    let public_forwarder = match control.public_forwarder() {
        PublicForwarderKind::Native => {
            let native_descriptor = if let Some((lease_exp, lease_cancel)) = live_lease.as_ref() {
                let active_attachment = native_attachment.as_ref().filter(|att| att.active());
                let incarnation = match &host_state {
                    Some(state) if !state.host_incarnation.trim().is_empty() => {
                        Some(state.host_incarnation.clone())
                    }
                    Some(_) => None,
                    None => active_attachment
                        .map(crate::control::device_proof::native_attachment_incarnation),
                };
                if !lease_cancel.is_cancelled() && active_attachment.is_some() {
                    incarnation.and_then(|host_incarnation| {
                        let descriptor_exp = max_resolve_expiry.min(*lease_exp);
                        (descriptor_exp > now).then(|| RouteEndpointDescriptor {
                            route_id: format!("native:{node_id}"),
                            kind: RouteKind::Native,
                            revision: 1,
                            host_incarnation,
                            capabilities: req.operations.clone(),
                            expires_at: descriptor_exp,
                            origin: None,
                            host_key_ref: None,
                        })
                    })
                } else {
                    None
                }
            } else {
                None
            };
            match native_descriptor {
                Some(descriptor) => PublicRouteState {
                    provider: PublicForwarderKind::Native,
                    readiness: RouteReadiness::Ready,
                    descriptor: Some(descriptor),
                },
                None => PublicRouteState {
                    provider: PublicForwarderKind::Native,
                    readiness: RouteReadiness::Unavailable,
                    descriptor: None,
                },
            }
        }
        PublicForwarderKind::Cloudflare => match control.tunnel_lifecycle() {
            None => PublicRouteState {
                provider: PublicForwarderKind::Cloudflare,
                readiness: RouteReadiness::Unavailable,
                descriptor: None,
            },
            Some(mgr) => {
                let readiness = mgr
                    .describe_binding(&actor.user_id, &node_id, live_lease_expires.is_some())
                    .await?;
                match readiness {
                    TunnelReadiness::Ready {
                        revision,
                        allocation_id,
                        hostname,
                        connector_incarnation,
                    } => {
                        let ready_descriptor = live_lease_expires
                            .zip(host_state.as_ref())
                            .filter(|(_, state)| {
                                state.host_incarnation == connector_incarnation
                                    && state.tunnel_disconnected_rev != Some(revision)
                            })
                            .and_then(|(lease_exp, state)| {
                                let exp = max_resolve_expiry.min(lease_exp);
                                (exp > now).then(|| RouteEndpointDescriptor {
                                    route_id: allocation_id,
                                    kind: RouteKind::Tunnel,
                                    revision,
                                    host_incarnation: state.host_incarnation.clone(),
                                    capabilities: req.operations.clone(),
                                    expires_at: exp,
                                    origin: Some(format!("https://{hostname}")),
                                    host_key_ref: Some(state.host_key_ref.clone()),
                                })
                            });
                        match ready_descriptor {
                            Some(descriptor) => PublicRouteState {
                                provider: PublicForwarderKind::Cloudflare,
                                readiness: RouteReadiness::Ready,
                                descriptor: Some(descriptor),
                            },
                            None => PublicRouteState {
                                provider: PublicForwarderKind::Cloudflare,
                                readiness: RouteReadiness::Unavailable,
                                descriptor: None,
                            },
                        }
                    }
                    other => PublicRouteState {
                        provider: PublicForwarderKind::Cloudflare,
                        readiness: map_tunnel_readiness(&other),
                        descriptor: None,
                    },
                }
            }
        },
    };

    let direct = if req.lan_direct_version == Some(LAN_DIRECT_PROTOCOL_V1) {
        live_lease_expires
            .zip(host_state.as_ref())
            .and_then(|(lease_exp, state)| {
                let direct_pub = state.direct_endpoint.as_ref()?;
                if direct_pub.expires_at <= now {
                    return None;
                }
                if !req
                    .operations
                    .iter()
                    .all(|op| direct_pub.capabilities.contains(op))
                {
                    return None;
                }
                let exp = max_resolve_expiry.min(lease_exp).min(direct_pub.expires_at);
                (exp > now).then(|| RouteEndpointDescriptor {
                    route_id: direct_pub.route_id.clone(),
                    kind: RouteKind::Direct,
                    revision: direct_pub.listener_revision,
                    host_incarnation: state.host_incarnation.clone(),
                    capabilities: req.operations.clone(),
                    expires_at: exp,
                    origin: Some(direct_pub.origin.clone()),
                    host_key_ref: Some(direct_pub.host_key_ref.clone()),
                })
            })
    } else {
        None
    };

    let expires_at = live_lease_expires.map_or(max_resolve_expiry, |lease_exp| {
        max_resolve_expiry.min(lease_exp)
    });
    let expires_at = expires_at.max(now.saturating_add(1));

    let response = ResolveComputerRouteResponse {
        computer_id: node_id,
        authority_epoch: control.authority_epoch(),
        deployment_revision: control.deployment_revision(),
        public_forwarder,
        direct,
        resolved_at: now,
        expires_at,
    };
    response.validate().map_err(TalosError::from)?;
    if automatic {
        #[derive(serde::Serialize)]
        #[serde(rename_all = "camelCase")]
        struct VerifiedResolve {
            #[serde(flatten)]
            route: ResolveComputerRouteResponse,
            host_verification_key: Option<String>,
        }
        let key =
            live_lease_expires.and_then(|_| host_state.map(|host| host.host_verification_key));
        return Ok(no_store_success(VerifiedResolve {
            route: response,
            host_verification_key: key,
        }));
    }
    Ok(no_store_success(response))
}

pub(super) async fn acquire_demand_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
    Path(node_id): Path<String>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let Json(req) = Json::<AcquireRouteDemandRequest>::from_bytes(&body)
        .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, "Invalid demand request."))?;
    let control = require_route_control(&server)?;
    req.validate().map_err(TalosError::from)?;
    if control.public_forwarder() != PublicForwarderKind::Cloudflare {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Tunnel activation demand is not permitted in Native forwarder mode.",
        )
        .into());
    }
    let mgr = control.tunnel_lifecycle().ok_or_else(|| {
        TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Tunnel lifecycle manager is not configured.",
        )
    })?;
    let (proof, _) = control
        .verify_user_proof_and_device(&server, &headers, &identity, &req.device_key_id)
        .await?;
    let actor = actor_from_identity(identity);

    control.verify_demand_proof(&node_id, &req.device_key_id, &headers, &uri, Some(&body))?;

    // Serialize demand acquisition with Computer deletion/unlink via directory.lock_lifecycle.
    // `mgr.acquire_demand` performs zero provider I/O and locks `mgr.node_lock` internally,
    // preserving strict lock order: directory.lock_lifecycle -> mgr.node_lock.
    let _lifecycle = server.directory().lock_lifecycle(&node_id).await;
    server
        .directory()
        .authorize_target(&actor, &node_id)
        .await?;
    let healthy_and_recent = server
        .directory()
        .authorized_node_snapshot(&actor, &node_id)
        .await?
        .is_some_and(|s| s.healthy_and_recent);
    if !healthy_and_recent {
        return Err(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Computer is unhealthy or missing a recent heartbeat.",
        )
        .into());
    }

    let lease = server
        .directory()
        .demand_lease(&node_id, &actor.user_id)
        .await
        .ok_or_else(|| TalosError::new(ErrorCode::ServiceUnavailable, "Computer lease expired."))?;
    let demand = DemandRequest {
        issuer: control.issuer().to_owned(),
        owner_user_id: actor.user_id,
        device_id: req.device_key_id,
        node_id,
        client_request_id: req.client_request_id,
        host_lease_live: true,
        ttl_secs: None,
    };
    let auth = crate::control::DemandAuthorization::capture(
        control.authority(),
        &demand,
        proof,
        req.target_session_id,
        req.operations,
        lease,
    )?;
    let handle = mgr.acquire_scoped(demand, Some(auth)).await?;

    let now = chrono::Utc::now().timestamp();
    let response = AcquireRouteDemandResponse {
        demand_id: handle.handle_id,
        computer_id: handle.node_id,
        readiness: map_tunnel_readiness(&handle.readiness),
        expires_at: handle.expires_at,
        retry_after_ms: handle.retry_after_secs.saturating_mul(1000),
    };
    response.validate(now).map_err(TalosError::from)?;
    Ok(no_store_success(response))
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ReleaseDemandQuery {
    device_key_id: Option<String>,
}

pub(super) async fn release_demand_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
    Path((node_id, demand_id)): Path<(String, String)>,
    Query(query): Query<ReleaseDemandQuery>,
    axum::extract::OriginalUri(uri): axum::extract::OriginalUri,
    body: axum::body::Bytes,
) -> Result<Response, ApiError> {
    let control = require_route_control(&server)?;
    if control.public_forwarder() != PublicForwarderKind::Cloudflare {
        return Err(TalosError::new(
            ErrorCode::Conflict,
            "Tunnel activation demand is not permitted in Native forwarder mode.",
        )
        .into());
    }
    let mgr = control.tunnel_lifecycle().ok_or_else(|| {
        TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Tunnel lifecycle manager is not configured.",
        )
    })?;
    let header = single_header_value(&headers, HEADER_DEVICE_KEY_ID)?;
    if header
        .zip(query.device_key_id.as_deref())
        .is_some_and(|(a, b)| a != b)
    {
        return Err(
            TalosError::new(ErrorCode::InvalidRequest, "Ambiguous device identity.").into(),
        );
    }
    let device_key_id = header
        .map(str::to_owned)
        .or_else(|| query.device_key_id.map(|v| v.trim().to_owned()))
        .filter(|v| !v.is_empty())
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Releasing a demand handle requires x-talos-device-key or deviceKeyId.",
            )
        })?;
    let (proof, _) = control
        .verify_user_proof_and_device(&server, &headers, &identity, &device_key_id)
        .await?;
    let actor = actor_from_identity(identity);

    if !body.is_empty() {
        return Err(
            TalosError::new(ErrorCode::InvalidRequest, "Unexpected release payload.").into(),
        );
    }
    control.verify_demand_proof(&node_id, &device_key_id, &headers, &uri, None)?;
    let outcome = mgr
        .release_scoped(
            ReleaseDemandRequest {
                issuer: control.issuer().to_owned(),
                owner_user_id: actor.user_id,
                device_id: device_key_id,
                node_id,
                handle_id: demand_id.clone(),
            },
            Some(proof.fingerprint()),
        )
        .await?;

    Ok(no_store_success(ReleaseRouteDemandResponse {
        demand_id,
        released: matches!(
            outcome,
            ReleaseDemandOutcome::Released | ReleaseDemandOutcome::AlreadyReleased
        ),
    }))
}

pub(super) async fn issue_grant_handler(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
    Path(node_id): Path<String>,
    Json(req): Json<IssueRouteGrantRequest>,
) -> Result<Response, ApiError> {
    let control = require_route_control(&server)?;
    req.validate().map_err(TalosError::from)?;
    let (proof, _proof_expires_at) = control
        .verify_user_proof_and_device(&server, &headers, &identity, &req.device_key_id)
        .await?;
    let actor = actor_from_identity(identity.clone());

    // Serialize grant issuance with node lifecycle mutations and (for Tunnel) Tunnel node_lock
    // in strict lock order: directory.lock_lifecycle -> mgr.node_lock.
    let _lifecycle = server.directory().lock_lifecycle(&node_id).await;
    let tunnel_lock = (req.kind == RouteKind::Tunnel)
        .then(|| {
            control
                .tunnel_lifecycle()
                .map(|mgr| mgr.node_lock(&node_id))
        })
        .flatten();
    let _tunnel_guard = match tunnel_lock.as_ref() {
        Some(lock) => Some(lock.lock().await),
        None => None,
    };

    server
        .directory()
        .authorize_target(&actor, &node_id)
        .await?;
    let healthy_and_recent = server
        .directory()
        .authorized_node_snapshot(&actor, &node_id)
        .await?
        .is_some_and(|s| s.healthy_and_recent);
    if !healthy_and_recent {
        return Err(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Computer is unhealthy or missing a recent heartbeat.",
        )
        .into());
    }

    let lease_expires_at = server
        .directory()
        .live_lease_snapshot(&node_id, &actor.user_id)
        .await
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::ResourceExpired,
                "Computer does not have a live Host lease.",
            )
        })?;
    let published = control.host_state_snapshot(&node_id).ok_or_else(|| {
        TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Host route-state has not been published for this Computer.",
        )
    })?;
    // Only the unambiguous pre-dispatch conflict is retryable. Never turn
    // an expired, unauthorized or mismatched selection into a retry signal.
    if req.kind == RouteKind::Tunnel
        && control.public_forwarder() == PublicForwarderKind::Cloudflare
        && req.host_incarnation == published.host_incarnation
        && req.authority_epoch == control.authority_epoch()
        && req.deployment_revision == control.deployment_revision()
        && !published.lease_cancel.is_cancelled()
        && server
            .directory()
            .store()
            .awaiting_planned_drain(&node_id, req.binding_revision)
            .await?
        && server
            .directory()
            .store()
            .get_route_binding(&node_id)
            .await?
            .is_some_and(|b| {
                b.state == crate::store::RouteBindingState::Draining
                    && b.owner_user_id == actor.user_id
                    && b.revision == req.binding_revision
                    && b.allocation_id == req.route_id
                    && b.connector_incarnation.as_ref() == Some(&req.host_incarnation)
                    && b.hostname
                        .is_some_and(|v| req.origin == format!("https://{v}"))
            })
    {
        control
            .verify_user_proof_and_device(&server, &headers, &identity, &req.device_key_id)
            .await?;
        let mut conflict = ApiError(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Tunnel is draining.",
        ))
        .into_response();
        conflict
            .extensions_mut()
            .insert(super::response::DrainingGrant);
        conflict.headers_mut().insert(
            "x-talos-route-draining",
            axum::http::HeaderValue::from_static("1"),
        );
        conflict.headers_mut().insert(
            "cache-control",
            axum::http::HeaderValue::from_static("no-store"),
        );
        conflict
            .headers_mut()
            .insert("retry-after", axum::http::HeaderValue::from_static("1"));
        return Ok(conflict);
    }
    let resolved_route = control
        .resolve_active_alternate_binding(
            &actor.user_id,
            &node_id,
            &published.host_incarnation,
            lease_expires_at,
            &req.route_id,
            req.kind,
        )
        .await?
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::PermissionDenied,
                "Requested alternate route is not currently published or ready.",
            )
        })?;
    if published.lease_cancel.is_cancelled() {
        return Err(TalosError::new(
            ErrorCode::ResourceExpired,
            "Computer lease has been cancelled.",
        )
        .into());
    }

    let response = control
        .authority()
        .issue_grant(IssueGrantInput {
            issuer: control.issuer().to_owned(),
            account_id: actor.user_id.clone(),
            actor_id: actor.user_id.clone(),
            audience: control.audience().to_owned(),
            computer_id: node_id.clone(),
            proof,
            resolved_route,
            host_lease: LiveHostLease {
                computer_id: node_id,
                owner_user_id: actor.user_id,
                host_incarnation: published.host_incarnation,
                lease_expires_at,
            },
            request: req,
        })
        .map_err(TalosError::from)?;
    Ok(no_store_success(response))
}
