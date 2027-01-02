//! Coalesced resolve, LAN Direct probe/suppression, Cloudflare Tunnel demand
//! activation lifetime, and alternate route session establishment.

use std::collections::HashMap;
use std::hash::Hash;
use std::sync::atomic::Ordering;
use std::time::Duration;

use talos_types::computer_routes::{
    validate_https_origin, CreateRouteSessionRequest, IssueRouteGrantRequest, PublicForwarderKind,
    ResolveComputerRouteRequest, ResolveComputerRouteResponse, RouteEndpointDescriptor,
    RouteFailureKind, RouteKind, RouteOperation, RouteReadiness, RouteSessionChallengeRequest,
    RouteSessionChallengeResponse, MAX_ROUTE_DESCRIPTOR_CACHE_SECS, MAX_ROUTE_SESSION_TTL_SECS,
};
use tokio::sync::watch;
use tokio::time::Instant;

use super::selection::{
    await_coalesced, is_closed_without_result, remaining_budget, ActiveAlternateSession,
    AdmissionKey, AdmissionOutcome, CachedResolve, ComputerConnectionManager, InFlightGuard,
    ResolveCacheKey, SelectedRoute, SessionCacheKey, SuppressionKey,
};
use super::transport::{RouteError, SessionProofInput};

// A long-lived client can visit many sessions, each with multiple read grants.
// Evict only cached entries. Active requests and streams own their own handles.
fn cache_binding<K: Eq + Hash + Clone, V>(
    cache: &mut HashMap<K, V>,
    key: K,
    value: V,
    expires: impl Fn(&V) -> Instant,
) {
    const MAX_BINDINGS: usize = 256;
    if cache.len() >= MAX_BINDINGS && !cache.contains_key(&key) {
        if let Some(oldest) = cache
            .iter()
            .min_by_key(|(_, entry)| expires(entry))
            .map(|(key, _)| key.clone())
        {
            cache.remove(&oldest);
        }
    }
    cache.insert(key, value);
}

impl ComputerConnectionManager {
    pub(super) async fn resolve_coalesced(
        &self,
        target_session_id: &str,
        operations: Vec<RouteOperation>,
        lan_direct_version: Option<u32>,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
    ) -> Result<ResolveComputerRouteResponse, RouteError> {
        let key = ResolveCacheKey {
            device_key_id: self.device_key_id.clone(),
            target_session_id: target_session_id.to_string(),
            operations: operations.clone(),
            lan_direct_version,
            network_generation: network_gen,
        };

        let cache_allowed = lan_direct_version.is_none() || self.network_changes_observable();
        let leader = {
            let mut state = self.state.lock().expect("manager state");
            if cache_allowed {
                if let Some(cached) = state.resolve_cache.get(&key) {
                    if cached.monotonic_expires_at > Instant::now()
                        && cached.response.expires_at > self.now_secs()
                    {
                        return Ok(cached.response.clone());
                    }
                    state.resolve_cache.remove(&key);
                }
            }
            if state
                .in_flight_resolves
                .get(&key)
                .is_some_and(is_closed_without_result)
            {
                state.in_flight_resolves.remove(&key);
            }
            if let Some(rx) = state.in_flight_resolves.get(&key).cloned() {
                Err(rx)
            } else {
                let (tx, rx) = watch::channel(None);
                state.in_flight_resolves.insert(key.clone(), rx.clone());
                Ok((tx, rx))
            }
        };
        let (leader_tx, leader_rx) = match leader {
            Ok(pair) => pair,
            Err(rx) => return await_coalesced(rx, deadline).await,
        };
        let _guard = InFlightGuard::new(&self.state, key.clone(), leader_rx, |s| {
            &mut s.in_flight_resolves
        });

        let result = self
            .execute_resolve(
                target_session_id,
                operations,
                lan_direct_version,
                lifecycle_gen,
                deadline,
            )
            .await;

        if let Ok(resp) = &result {
            let cache_allowed = lan_direct_version.is_none() || self.network_changes_observable();
            let mut state = self.state.lock().expect("manager state");
            if cache_allowed
                && self.lifecycle_generation() == lifecycle_gen
                && self.network_generation() == network_gen
                && !self.disposed.load(Ordering::SeqCst)
            {
                let ttl_secs = (resp.expires_at - self.now_secs())
                    .clamp(1, MAX_ROUTE_DESCRIPTOR_CACHE_SECS)
                    as u64;
                cache_binding(
                    &mut state.resolve_cache,
                    key,
                    CachedResolve {
                        response: resp.clone(),
                        monotonic_expires_at: Instant::now() + Duration::from_secs(ttl_secs),
                    },
                    |entry| entry.monotonic_expires_at,
                );
            }
        }
        drop(_guard);
        let _ = leader_tx.send(Some(result.clone()));
        result
    }

    pub(super) async fn execute_resolve(
        &self,
        target_session_id: &str,
        operations: Vec<RouteOperation>,
        lan_direct_version: Option<u32>,
        lifecycle_gen: u64,
        deadline: Instant,
    ) -> Result<ResolveComputerRouteResponse, RouteError> {
        let token = self.ensure_active(lifecycle_gen)?;
        let timeout = remaining_budget(deadline)?;
        let response = self
            .control
            .resolve_computer_route(
                &token,
                &self.scope.computer_id,
                &ResolveComputerRouteRequest {
                    target_session_id: target_session_id.to_string(),
                    operations,
                    lan_direct_version,
                    device_key_id: self.device_key_id.clone(),
                },
                timeout,
            )
            .await?;
        self.ensure_active(lifecycle_gen)?;
        Ok(response)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn try_direct_route(
        &self,
        resolved: &ResolveComputerRouteResponse,
        direct: &RouteEndpointDescriptor,
        operation: RouteOperation,
        target_session_id: &str,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
    ) -> Result<Option<SelectedRoute>, RouteError> {
        if !direct.capabilities.contains(&operation) || direct.expires_at <= self.now_secs() {
            return Ok(None);
        }
        let origin = direct.origin.as_deref().ok_or_else(|| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "Direct descriptor missing origin.",
            )
            .with_route_kind(RouteKind::Direct)
        })?;
        validate_https_origin(origin, RouteKind::Direct)?;

        let suppression_key = SuppressionKey {
            route_id: direct.route_id.clone(),
            origin: origin.to_string(),
            binding_revision: direct.revision,
            network_generation: network_gen,
        };
        if self.is_lan_suppressed(&suppression_key) {
            return Ok(None);
        }

        if let Err(kind) = self.platform.check_lan_eligibility(origin).await {
            if kind.permits_public_fallback() {
                if kind.permits_reachability_suppression() {
                    self.record_lan_suppression(suppression_key);
                }
                return Ok(None);
            }
            return Err(
                RouteError::new(kind, "Direct LAN eligibility failed closed.")
                    .with_route_kind(RouteKind::Direct),
            );
        }

        match self
            .admit_alternate_session_coalesced(
                resolved,
                direct,
                origin,
                operation,
                target_session_id,
                lifecycle_gen,
                network_gen,
                deadline,
                Some(suppression_key),
            )
            .await?
        {
            AdmissionOutcome::Admitted(session) => Ok(Some(SelectedRoute::Alternate(*session))),
            AdmissionOutcome::FallbackToPublic => Ok(None),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn admit_alternate_session_coalesced(
        &self,
        resolved: &ResolveComputerRouteResponse,
        descriptor: &RouteEndpointDescriptor,
        origin: &str,
        operation: RouteOperation,
        target_session_id: &str,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
        suppression_key: Option<SuppressionKey>,
    ) -> Result<AdmissionOutcome, RouteError> {
        let key = AdmissionKey {
            device_key_id: self.device_key_id.clone(),
            target_session_id: target_session_id.to_string(),
            operations: vec![operation],
            route_kind: descriptor.kind,
            route_id: descriptor.route_id.clone(),
            deployment_revision: resolved.deployment_revision,
            binding_revision: descriptor.revision,
            host_incarnation: descriptor.host_incarnation.clone(),
            authority_epoch: resolved.authority_epoch.clone(),
            origin: origin.to_string(),
            network_generation: network_gen,
        };

        let leader = {
            if let Some(warm) = self.find_warm_session_for_binding(
                descriptor.kind,
                target_session_id,
                operation,
                lifecycle_gen,
                network_gen,
                resolved,
                descriptor,
                origin,
            ) {
                return Ok(AdmissionOutcome::Admitted(Box::new(warm)));
            }
            let mut state = self.state.lock().expect("manager state");
            if state
                .in_flight_admissions
                .get(&key)
                .is_some_and(is_closed_without_result)
            {
                state.in_flight_admissions.remove(&key);
            }
            if let Some(rx) = state.in_flight_admissions.get(&key).cloned() {
                Err(rx)
            } else {
                let (tx, rx) = watch::channel(None);
                state.in_flight_admissions.insert(key.clone(), rx.clone());
                Ok((tx, rx))
            }
        };
        let (leader_tx, leader_rx) = match leader {
            Ok(pair) => pair,
            Err(rx) => return await_coalesced(rx, deadline).await,
        };
        let _guard =
            InFlightGuard::new(&self.state, key, leader_rx, |s| &mut s.in_flight_admissions);

        let result = self
            .execute_cold_admission(
                resolved,
                descriptor,
                origin,
                operation,
                target_session_id,
                lifecycle_gen,
                network_gen,
                deadline,
                suppression_key,
            )
            .await;

        drop(_guard);
        let _ = leader_tx.send(Some(result.clone()));
        result
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_cold_admission(
        &self,
        resolved: &ResolveComputerRouteResponse,
        descriptor: &RouteEndpointDescriptor,
        origin: &str,
        operation: RouteOperation,
        target_session_id: &str,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
        suppression_key: Option<SuppressionKey>,
    ) -> Result<AdmissionOutcome, RouteError> {
        let challenge_timeout = match descriptor.kind {
            RouteKind::Direct => remaining_budget(deadline)?.min(self.cold_lan_probe_budget),
            _ => remaining_budget(deadline)?,
        };
        // Only the transport can distinguish pre-header reachability loss
        // from a stalled response. Guard custom transports at the operation
        // deadline without treating an ambiguous timeout as a fallback signal.
        let probe = self.execute_challenge(
            descriptor,
            origin,
            descriptor.kind,
            lifecycle_gen,
            challenge_timeout,
        );
        let challenge = match tokio::time::timeout_at(deadline, probe)
            .await
            .map_err(|_| {
                RouteError::new(
                    RouteFailureKind::AmbiguousPlatformError,
                    "Route operation deadline exceeded.",
                )
                .with_route_kind(descriptor.kind)
            })? {
            Ok(challenge) => challenge,
            Err(err)
                if descriptor.kind == RouteKind::Direct && err.kind.permits_public_fallback() =>
            {
                if err.kind.permits_reachability_suppression() {
                    if let Some(key) = suppression_key {
                        self.record_lan_suppression(key);
                    }
                }
                return Ok(AdmissionOutcome::FallbackToPublic);
            }
            Err(err) => return Err(err),
        };

        self.ensure_active(lifecycle_gen)?;
        if descriptor.kind == RouteKind::Direct && self.network_generation() != network_gen {
            return Err(RouteError::new(
                RouteFailureKind::TransportLostBeforeDispatch,
                "Network changed during Direct LAN selection.",
            )
            .with_route_kind(RouteKind::Direct));
        }

        let session = self
            .establish_alternate_session(
                resolved,
                descriptor,
                origin,
                &challenge,
                operation,
                target_session_id,
                lifecycle_gen,
                network_gen,
                deadline,
            )
            .await?;
        Ok(AdmissionOutcome::Admitted(Box::new(session)))
    }

    async fn execute_challenge(
        &self,
        descriptor: &RouteEndpointDescriptor,
        origin: &str,
        route_kind: RouteKind,
        lifecycle_gen: u64,
        timeout: Duration,
    ) -> Result<RouteSessionChallengeResponse, RouteError> {
        let expected_key_ref = descriptor.host_key_ref.as_deref().ok_or_else(|| {
            RouteError::new(
                RouteFailureKind::MalformedDiscovery,
                "Alternate descriptor missing hostKeyRef.",
            )
            .with_route_kind(route_kind)
        })?;
        let request = RouteSessionChallengeRequest {
            client_nonce: uuid::Uuid::new_v4().to_string(),
            intended_origin: origin.to_string(),
            computer_id: self.scope.computer_id.clone(),
            host_incarnation: descriptor.host_incarnation.clone(),
            route_id: descriptor.route_id.clone(),
            binding_revision: descriptor.revision,
        };

        let response = self
            .control
            .send_host_challenge(origin, route_kind, &request, timeout)
            .await?;

        self.ensure_active(lifecycle_gen)?;

        if response.client_nonce != request.client_nonce
            || response.computer_id != request.computer_id
            || response.host_incarnation != request.host_incarnation
            || response.route_id != request.route_id
            || response.binding_revision != request.binding_revision
            || response.host_key_ref != expected_key_ref
            || response.expires_at <= self.now_secs()
        {
            return Err(RouteError::new(
                RouteFailureKind::HostProofInvalid,
                "Host challenge response binding mismatch or expired challenge.",
            )
            .with_route_kind(route_kind));
        }

        self.platform
            .verify_host_challenge(
                &request,
                &response,
                expected_key_ref,
                route_kind,
                self.now_secs(),
            )
            .await
            .map_err(|kind| {
                RouteError::new(kind, "Platform Host challenge verification failed.")
                    .with_route_kind(route_kind)
            })?;

        Ok(response)
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) async fn select_public_forwarder(
        &self,
        resolved: &ResolveComputerRouteResponse,
        operation: RouteOperation,
        target_session_id: &str,
        lan_direct_negotiated: bool,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
    ) -> Result<SelectedRoute, RouteError> {
        let cloud_token = self.ensure_active(lifecycle_gen)?;
        match resolved.public_forwarder.provider {
            PublicForwarderKind::Native => {
                if resolved.public_forwarder.readiness != RouteReadiness::Ready {
                    return Err(RouteError::new(
                        RouteFailureKind::LeaseUnavailableOrExpired,
                        "Native public forwarder is not ready.",
                    )
                    .with_route_kind(RouteKind::Native));
                }
                if let Some(desc) = &resolved.public_forwarder.descriptor {
                    if !desc.capabilities.contains(&operation) {
                        return Err(RouteError::new(
                            RouteFailureKind::OperationNotAllowed,
                            "Requested operation is not permitted on this Native binding.",
                        )
                        .with_route_kind(RouteKind::Native));
                    }
                }
                let fallback_marker = if lan_direct_negotiated {
                    Some("lan-miss")
                } else {
                    Some("native")
                };
                Ok(SelectedRoute::Native {
                    control_origin: self.control.control_origin().clone(),
                    computer_id: self.scope.computer_id.clone(),
                    cloud_token,
                    fallback_marker,
                    device_key_id: Some(self.device_key_id.clone()),
                    lifecycle_generation: lifecycle_gen,
                })
            }
            PublicForwarderKind::Cloudflare => {
                self.select_cloudflare_tunnel(
                    resolved,
                    operation,
                    target_session_id,
                    lifecycle_gen,
                    network_gen,
                    deadline,
                )
                .await
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn establish_alternate_session(
        &self,
        resolved: &ResolveComputerRouteResponse,
        descriptor: &RouteEndpointDescriptor,
        origin: &str,
        challenge: &RouteSessionChallengeResponse,
        operation: RouteOperation,
        target_session_id: &str,
        lifecycle_gen: u64,
        network_gen: u64,
        deadline: Instant,
    ) -> Result<ActiveAlternateSession, RouteError> {
        let cloud_token = self.ensure_active(lifecycle_gen)?;
        let grant = self
            .control
            .issue_grant(
                &cloud_token,
                &self.scope.computer_id,
                &IssueRouteGrantRequest {
                    route_id: descriptor.route_id.clone(),
                    kind: descriptor.kind,
                    origin: origin.to_string(),
                    host_incarnation: descriptor.host_incarnation.clone(),
                    authority_epoch: resolved.authority_epoch.clone(),
                    binding_revision: descriptor.revision,
                    deployment_revision: resolved.deployment_revision,
                    device_key_id: self.device_key_id.clone(),
                    target_session_id: target_session_id.to_string(),
                    operations: vec![operation],
                },
                remaining_budget(deadline)?,
            )
            .await?;

        self.ensure_active(lifecycle_gen)?;
        if grant.expires_at <= self.now_secs()
            || grant.authority_epoch != resolved.authority_epoch
            || grant.route_id != descriptor.route_id
            || grant.route_kind != descriptor.kind
        {
            return Err(RouteError::new(
                RouteFailureKind::GrantInvalidOrConsumed,
                "Issued grant is expired or does not match resolved route authority.",
            )
            .with_route_kind(descriptor.kind));
        }

        let device_proof = self
            .platform
            .sign_session_proof(&SessionProofInput {
                challenge_id: challenge.challenge_id.clone(),
                client_nonce: challenge.client_nonce.clone(),
                grant_id: grant.grant_id.clone(),
                grant_token: grant.grant_token.clone(),
                device_key_id: self.device_key_id.clone(),
                intended_origin: origin.to_string(),
                computer_id: self.scope.computer_id.clone(),
                host_incarnation: descriptor.host_incarnation.clone(),
                route_id: descriptor.route_id.clone(),
                route_kind: descriptor.kind,
                binding_revision: descriptor.revision,
                target_session_id: target_session_id.to_string(),
                requested_operations: vec![operation],
            })
            .await
            .map_err(|kind| {
                RouteError::new(kind, "Failed to sign device proof for route session.")
                    .with_route_kind(descriptor.kind)
            })?;

        // Re-check account and Direct network generation after async signing before dispatch.
        let cloud_token = self.ensure_active(lifecycle_gen)?;
        if descriptor.kind == RouteKind::Direct && self.network_generation() != network_gen {
            return Err(RouteError::new(
                RouteFailureKind::TransportLostBeforeDispatch,
                "Network changed after signing Direct session proof.",
            )
            .with_route_kind(RouteKind::Direct));
        }

        let created = self
            .control
            .create_route_session(
                origin,
                descriptor.kind,
                &cloud_token,
                &CreateRouteSessionRequest {
                    challenge_id: challenge.challenge_id.clone(),
                    grant_token: grant.grant_token,
                    device_key_id: self.device_key_id.clone(),
                    device_proof,
                },
                remaining_budget(deadline)?,
            )
            .await?;

        self.ensure_active(lifecycle_gen)?;
        let now_wall = self.now_secs();
        if created.route_id != descriptor.route_id
            || created.route_kind != descriptor.kind
            || created.expires_at <= now_wall
        {
            return Err(RouteError::new(
                RouteFailureKind::GrantInvalidOrConsumed,
                "Established route session failed routeId, routeKind, or expiry validation.",
            )
            .with_route_kind(descriptor.kind));
        }
        let mut seen_ops = std::collections::BTreeSet::new();
        for &op in &created.allowed_operations {
            if !seen_ops.insert(op) || !descriptor.capabilities.contains(&op) {
                return Err(RouteError::new(
                    RouteFailureKind::OperationNotAllowed,
                    "Established route session contains duplicate or out-of-scope operations.",
                )
                .with_route_kind(descriptor.kind));
            }
        }
        if !created.allowed_operations.contains(&operation) {
            return Err(RouteError::new(
                RouteFailureKind::OperationNotAllowed,
                "Established route session does not permit the requested operation.",
            )
            .with_route_kind(descriptor.kind));
        }

        let ttl_secs = (created.expires_at - now_wall).min(MAX_ROUTE_SESSION_TTL_SECS) as u64;
        let session = ActiveAlternateSession {
            route_kind: descriptor.kind,
            origin: origin.to_string(),
            route_id: descriptor.route_id.clone(),
            host_incarnation: descriptor.host_incarnation.clone(),
            authority_epoch: resolved.authority_epoch.clone(),
            deployment_revision: resolved.deployment_revision,
            binding_revision: descriptor.revision,
            route_session_id: created.route_session_id,
            session_token: created.session_token,
            decision_id: created.decision_id,
            device_key_id: self.device_key_id.clone(),
            target_session_id: target_session_id.to_string(),
            allowed_operations: created.allowed_operations,
            expires_at: created.expires_at,
            monotonic_expires_at: Instant::now() + Duration::from_secs(ttl_secs),
            lifecycle_generation: lifecycle_gen,
            network_generation: network_gen,
        };

        let cache_key = SessionCacheKey {
            device_key_id: self.device_key_id.clone(),
            target_session_id: target_session_id.to_string(),
            operations: vec![operation],
            route_kind: descriptor.kind,
            origin: origin.to_string(),
            deployment_revision: resolved.deployment_revision,
            binding_revision: descriptor.revision,
            host_incarnation: descriptor.host_incarnation.clone(),
            authority_epoch: resolved.authority_epoch.clone(),
            network_generation: network_gen,
        };
        // Serialize publication with logout and Direct network invalidation.
        let mut state = self.state.lock().expect("manager state");
        if self.disposed.load(Ordering::SeqCst) || self.lifecycle_generation() != lifecycle_gen {
            return Err(RouteError::new(
                RouteFailureKind::AccessRevoked,
                "Computer session invalidated.",
            ));
        }
        if descriptor.kind == RouteKind::Direct && self.network_generation() != network_gen {
            return Err(RouteError::new(
                RouteFailureKind::TransportLostBeforeDispatch,
                "Network changed before Direct session could be published.",
            )
            .with_route_kind(RouteKind::Direct));
        }
        if descriptor.kind != RouteKind::Direct || self.network_changes_observable() {
            cache_binding(
                &mut state.session_cache,
                cache_key,
                session.clone(),
                |entry| entry.monotonic_expires_at,
            );
        }

        Ok(session)
    }
}
