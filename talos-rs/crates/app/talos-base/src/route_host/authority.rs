//! `RemoteIngressAuthority` adapter bridging `talos-gateway-http`'s restricted
//! ingress router to `crate::remote_sessions::RemoteSessionRegistry`.

use std::collections::{BTreeSet, HashMap};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

use async_trait::async_trait;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_gateway_http::{
    AuthorizedRemoteRequest, PrecheckedRemoteSession, RemoteIngressAuthority,
    RemotePrincipalClaims, RemoteRequestProof, RemoteRequestScope, RestrictedIngressConfig,
    VerifiedRemotePrincipal as GatewayVerifiedRemotePrincipal,
};
use talos_types::computer_routes::{
    validate_https_origin, CreateRouteSessionRequest, CreateRouteSessionResponse,
    RouteBindingActivity, RouteKind, RouteOperation, RouteSessionChallengeRequest,
    RouteSessionChallengeResponse,
};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::remote_sessions::{
    AdmitRemoteSessionRequest, AuthorizeOperationRequest, RemoteSessionClock,
    RemoteSessionRegistry, SystemRemoteSessionClock,
};

use super::proof::{
    constant_time_eq_bytes, sha256_base64url, sha256_bytes, ChallengeTokenCodec,
    ChallengeTokenPayload, DeviceProofVerifier, HostChallengeTranscript, HostProofSigner,
    RequestDeviceProof, SessionCreateDeviceProof, DEVICE_PROOF_VERSION_V1, MAX_PROOF_NONCE_BYTES,
};
use super::replay::ReplayState;

/// Maximum accepted byte length for a client challenge nonce.
pub const MAX_CHALLENGE_NONCE_BYTES: usize = 256;
/// Default TTL for stateless Host challenges (30 s).
pub const DEFAULT_CHALLENGE_TTL: Duration = Duration::from_secs(30);
/// Default maximum lifetime accepted for a signed device proof envelope (60 s).
pub const DEFAULT_MAX_PROOF_TTL: Duration = Duration::from_secs(60);
/// Default allowed clock skew for device proof `issuedAt` / replay retention (5 s).
pub const DEFAULT_MAX_CLOCK_SKEW: Duration = Duration::from_secs(5);
/// Default maximum retained replay entries across challenges and proof nonces.
pub const DEFAULT_MAX_REPLAY_ENTRIES: usize = 4096;
/// Default maximum indexed live sessions tracked by the ingress adapter.
pub const DEFAULT_MAX_INDEXED_SESSIONS: usize = 2048;

/// Validated identity and route binding for one restricted Direct or Tunnel listener.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteIngressBinding {
    pub computer_id: String,
    pub host_incarnation: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub origin: String,
    pub binding_revision: u64,
}

impl RouteIngressBinding {
    pub fn validate(&self) -> TalosResult<()> {
        if self.route_kind == RouteKind::Native {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Restricted route ingress supports Direct or Tunnel bindings only.",
            ));
        }
        if self.computer_id.trim().is_empty()
            || self.host_incarnation.trim().is_empty()
            || self.route_id.trim().is_empty()
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Route ingress binding requires computerId, hostIncarnation and routeId.",
            ));
        }
        if self.binding_revision == 0 {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Route ingress binding requires a positive bindingRevision.",
            ));
        }
        validate_https_origin(&self.origin, self.route_kind).map_err(TalosError::from)?;
        Ok(())
    }

    /// Build the matching `RestrictedIngressConfig` for `HttpServer::restricted_remote_router`.
    pub fn to_restricted_ingress_config(
        &self,
        allowed_origins: impl IntoIterator<Item = impl Into<String>>,
    ) -> TalosResult<RestrictedIngressConfig> {
        self.validate()?;
        RestrictedIngressConfig::new(self.route_kind, &self.computer_id, &self.origin)?
            .with_allowed_origins(allowed_origins)
    }
}

/// Tunable security bounds for [`HostRouteIngressAuthority`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RouteIngressAuthorityConfig {
    pub challenge_ttl: Duration,
    pub max_proof_ttl: Duration,
    pub max_clock_skew: Duration,
    pub max_replay_entries: usize,
    pub max_indexed_sessions: usize,
}

impl Default for RouteIngressAuthorityConfig {
    fn default() -> Self {
        Self {
            challenge_ttl: DEFAULT_CHALLENGE_TTL,
            max_proof_ttl: DEFAULT_MAX_PROOF_TTL,
            max_clock_skew: DEFAULT_MAX_CLOCK_SKEW,
            max_replay_entries: DEFAULT_MAX_REPLAY_ENTRIES,
            max_indexed_sessions: DEFAULT_MAX_INDEXED_SESSIONS,
        }
    }
}

impl RouteIngressAuthorityConfig {
    fn validate(&self) -> TalosResult<()> {
        if self.challenge_ttl.as_secs() == 0
            || self.max_proof_ttl.as_secs() == 0
            || self.max_replay_entries == 0
            || self.max_indexed_sessions == 0
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Route ingress authority bounds must be greater than zero.",
            ));
        }
        Ok(())
    }
}

struct IndexedSession {
    route_session_id: String,
    device_key_id: String,
    target_session_id: String,
    expires_at: i64,
    cancel: CancellationToken,
}

struct BindingGateState {
    binding: Option<Arc<RouteIngressBinding>>,
    admission_fenced: bool,
}

/// Host-side [`RemoteIngressAuthority`] implementation backed by
/// [`RemoteSessionRegistry`], an Ed25519 [`HostProofSigner`], and a fail-closed
/// [`DeviceProofVerifier`].
pub struct HostRouteIngressAuthority {
    binding: RwLock<BindingGateState>,
    registry: Arc<RemoteSessionRegistry>,
    host_signer: Arc<dyn HostProofSigner>,
    device_verifier: Arc<dyn DeviceProofVerifier>,
    clock: Arc<dyn RemoteSessionClock>,
    challenge_codec: ChallengeTokenCodec,
    config: RouteIngressAuthorityConfig,
    replay: Mutex<ReplayState>,
    sessions: Mutex<HashMap<[u8; 32], IndexedSession>>,
}

impl HostRouteIngressAuthority {
    pub fn new(
        binding: RouteIngressBinding,
        registry: Arc<RemoteSessionRegistry>,
        host_signer: Arc<dyn HostProofSigner>,
        device_verifier: Arc<dyn DeviceProofVerifier>,
        config: RouteIngressAuthorityConfig,
    ) -> TalosResult<Self> {
        Self::new_with_clock(
            binding,
            registry,
            host_signer,
            device_verifier,
            Arc::new(SystemRemoteSessionClock),
            config,
        )
    }

    pub fn new_with_clock(
        binding: RouteIngressBinding,
        registry: Arc<RemoteSessionRegistry>,
        host_signer: Arc<dyn HostProofSigner>,
        device_verifier: Arc<dyn DeviceProofVerifier>,
        clock: Arc<dyn RemoteSessionClock>,
        config: RouteIngressAuthorityConfig,
    ) -> TalosResult<Self> {
        binding.validate()?;
        config.validate()?;
        let challenge_codec = ChallengeTokenCodec::generate()?;
        Ok(Self {
            binding: RwLock::new(BindingGateState {
                binding: Some(Arc::new(binding)),
                admission_fenced: false,
            }),
            registry,
            host_signer,
            device_verifier,
            clock,
            challenge_codec,
            config,
            replay: Mutex::new(ReplayState::default()),
            sessions: Mutex::new(HashMap::new()),
        })
    }

    /// Update the active route binding (for example after a listener or revision rotation).
    /// Challenges issued for older revisions will fail binding validation immediately.
    pub fn update_binding(&self, binding: RouteIngressBinding) -> TalosResult<()> {
        binding.validate()?;
        self.replace_binding(Some(binding));
        Ok(())
    }

    /// Retire this ingress binding so all future challenge, session creation and
    /// authorization attempts fail closed immediately.
    pub fn retire_binding(&self) {
        self.replace_binding(None);
    }

    /// Atomically fence new Tunnel admissions for the exact `(route_id, binding_revision)`
    /// under the admission gate write lock and sample post-fence Tunnel activity counts
    /// while holding that lock. Existing live sessions and Direct ingress remain unaffected.
    pub fn fence_admissions_and_sample_activity(
        &self,
        route_id: &str,
        binding_revision: u64,
    ) -> Option<RouteBindingActivity> {
        let mut gate = self
            .binding
            .write()
            .expect("route ingress binding poisoned");
        let active = gate.binding.as_ref()?;
        if active.route_kind != RouteKind::Tunnel
            || active.route_id != route_id
            || active.binding_revision != binding_revision
        {
            return None;
        }
        gate.admission_fenced = true;
        Some(
            self.registry
                .binding_activity(route_id, RouteKind::Tunnel, binding_revision),
        )
    }

    /// Reopen Tunnel admissions for the exact `(route_id, binding_revision)` after
    /// an authorized `Resume` command.
    pub fn unfence_admissions(&self, route_id: &str, binding_revision: u64) -> bool {
        let mut gate = self
            .binding
            .write()
            .expect("route ingress binding poisoned");
        let Some(active) = gate.binding.as_ref() else {
            return false;
        };
        if active.route_kind != RouteKind::Tunnel
            || active.route_id != route_id
            || active.binding_revision != binding_revision
        {
            return false;
        }
        gate.admission_fenced = false;
        true
    }

    pub fn is_admission_fenced(&self) -> bool {
        self.binding
            .read()
            .expect("route ingress binding poisoned")
            .admission_fenced
    }

    fn replace_binding(&self, next: Option<RouteIngressBinding>) {
        // Publish and retire under the same lock order as index_session.
        let mut gate = self
            .binding
            .write()
            .expect("route ingress binding poisoned");
        if gate.binding.as_deref() == next.as_ref() {
            gate.admission_fenced = false;
            return;
        }
        gate.binding = next.map(Arc::new);
        gate.admission_fenced = false;
        let retired = std::mem::take(&mut *self.sessions.lock().expect("session index poisoned"));
        drop(gate);
        for session in retired.into_values() {
            session.cancel.cancel();
            self.registry.close_session(&session.route_session_id);
        }
    }

    pub fn host_key_ref(&self) -> &str {
        self.host_signer.host_key_ref()
    }

    pub fn host_verification_key(&self) -> &str {
        self.host_signer.host_verification_key()
    }

    pub fn registry(&self) -> &Arc<RemoteSessionRegistry> {
        &self.registry
    }

    fn current_binding(&self) -> TalosResult<Arc<RouteIngressBinding>> {
        self.binding
            .read()
            .expect("route ingress binding poisoned")
            .binding
            .clone()
            .ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Restricted route ingress binding is retired or inactive.",
                )
            })
    }

    fn current_admitting_binding(&self) -> TalosResult<Arc<RouteIngressBinding>> {
        let gate = self.binding.read().expect("route ingress binding poisoned");
        if gate.admission_fenced {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Restricted route ingress is draining; new admissions are fenced.",
            ));
        }
        gate.binding.clone().ok_or_else(|| {
            TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Restricted route ingress binding is retired or inactive.",
            )
        })
    }

    fn validate_proof_timestamps(
        &self,
        issued_at: i64,
        expires_at: i64,
        now_unix: i64,
    ) -> TalosResult<()> {
        let max_skew = self.config.max_clock_skew.as_secs() as i64;
        let max_ttl = self.config.max_proof_ttl.as_secs() as i64;
        if issued_at <= 0 || expires_at <= issued_at {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Device proof timestamps are invalid.",
            ));
        }
        if issued_at > now_unix.saturating_add(max_skew) {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Device proof issuedAt is too far in the future.",
            ));
        }
        if expires_at <= now_unix {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Device proof has expired.",
            ));
        }
        if expires_at.saturating_sub(issued_at) > max_ttl {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Device proof TTL exceeds the allowed maximum.",
            ));
        }
        Ok(())
    }

    fn consume_session_create_replay(
        &self,
        challenge_nonce_id: &str,
        device_key_id: &str,
        proof_nonce: &str,
        retain_until: i64,
        now_unix: i64,
    ) -> TalosResult<()> {
        self.replay
            .lock()
            .expect("replay cache poisoned")
            .consume_session_create(
                challenge_nonce_id,
                device_key_id,
                proof_nonce,
                retain_until,
                now_unix,
                self.config.max_replay_entries,
            )
    }

    fn check_request_not_replayed(
        &self,
        route_session_id: &str,
        device_key_id: &str,
        proof_nonce: &str,
        now_unix: i64,
    ) -> TalosResult<()> {
        self.replay
            .lock()
            .expect("replay cache poisoned")
            .check_request_not_replayed(route_session_id, device_key_id, proof_nonce, now_unix)
    }

    fn consume_request_replay(
        &self,
        route_session_id: &str,
        device_key_id: &str,
        proof_nonce: &str,
        retain_until: i64,
        now_unix: i64,
    ) -> TalosResult<()> {
        self.replay
            .lock()
            .expect("replay cache poisoned")
            .consume_request(
                route_session_id,
                device_key_id,
                proof_nonce,
                retain_until,
                now_unix,
                self.config.max_replay_entries,
            )
    }

    fn index_session(
        &self,
        expected: &Arc<RouteIngressBinding>,
        session_token: &str,
        entry: IndexedSession,
        now_unix: i64,
    ) -> TalosResult<()> {
        // Redemption awaits Control. Even an identical rebind is a new listener lifetime.
        let gate = self.binding.read().expect("route ingress binding poisoned");
        if gate.admission_fenced
            || !gate
                .binding
                .as_ref()
                .is_some_and(|active| Arc::ptr_eq(active, expected))
            || entry.cancel.is_cancelled()
            || entry.expires_at <= now_unix
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Route session expired, fenced, or the listener changed during admission.",
            ));
        }
        let digest = sha256_bytes(session_token.as_bytes());
        let mut guard = self.sessions.lock().expect("session index poisoned");
        guard.retain(|_, existing| {
            !existing.cancel.is_cancelled() && existing.expires_at > now_unix
        });
        if guard.len() >= self.config.max_indexed_sessions && !guard.contains_key(&digest) {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Host restricted ingress session index capacity reached.",
            ));
        }
        guard.insert(digest, entry);
        Ok(())
    }

    fn lookup_session(
        &self,
        session_token: &str,
        now_unix: i64,
    ) -> TalosResult<(String, String, String, i64)> {
        let digest = sha256_bytes(session_token.as_bytes());
        let mut guard = self.sessions.lock().expect("session index poisoned");
        let Some(entry) = guard.get(&digest) else {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Route session token is unknown, expired or revoked.",
            ));
        };
        if entry.cancel.is_cancelled() || entry.expires_at <= now_unix {
            guard.remove(&digest);
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Route session has expired or been cancelled.",
            ));
        }
        Ok((
            entry.route_session_id.clone(),
            entry.device_key_id.clone(),
            entry.target_session_id.clone(),
            entry.expires_at,
        ))
    }

    fn verify_request_proof(
        &self,
        binding: &RouteIngressBinding,
        expected_request_path: Option<&str>,
        proof: &RemoteRequestProof,
        scope: &RemoteRequestScope,
        now_unix: i64,
    ) -> TalosResult<(String, String, i64, RequestDeviceProof)> {
        if proof.session_token.trim().is_empty()
            || proof.device_proof.trim().is_empty()
            || scope.session_id.trim().is_empty()
            || expected_request_path.is_some_and(|path| path.trim().is_empty())
        {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Route request requires session token, device proof and valid target scope.",
            ));
        }

        let (route_session_id, device_key_id, indexed_target_session_id, expires_at) =
            self.lookup_session(&proof.session_token, now_unix)?;

        let device_proof = RequestDeviceProof::decode_wire(&proof.device_proof)?;
        if device_proof.version != DEVICE_PROOF_VERSION_V1 {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Unsupported per-request device proof version.",
            ));
        }
        if device_proof.nonce.trim().is_empty() || device_proof.nonce.len() > MAX_PROOF_NONCE_BYTES
        {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Per-request device proof nonce is empty or exceeds size limit.",
            ));
        }
        if device_proof.request_path.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Per-request device proof request path must not be empty.",
            ));
        }
        self.validate_proof_timestamps(device_proof.issued_at, device_proof.expires_at, now_unix)?;

        if device_proof.route_session_id != route_session_id
            || device_proof.device_key_id != device_key_id
            || device_proof.computer_id != binding.computer_id
            || device_proof.route_id != binding.route_id
            || device_proof.route_kind != binding.route_kind
            || device_proof.origin != binding.origin
            || expected_request_path.is_some_and(|path| device_proof.request_path != path)
            || device_proof.operation != scope.operation
            || device_proof.target_session_id != scope.session_id
            || device_proof.target_session_id != indexed_target_session_id
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Per-request device proof does not match route session or request scope.",
            ));
        }

        let signature_bytes = device_proof.signature_bytes()?;
        self.device_verifier.verify_device_signature(
            &device_key_id,
            &device_proof.canonical_bytes(),
            &signature_bytes,
        )?;

        Ok((route_session_id, device_key_id, expires_at, device_proof))
    }
}

mod ingress;

fn validate_requested_operations(operations: &[RouteOperation]) -> TalosResult<()> {
    if operations.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Device proof must request at least one allowed operation.",
        ));
    }
    let mut seen = BTreeSet::new();
    for &operation in operations {
        if !seen.insert(operation) {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Device proof requestedOperations must not contain duplicates.",
            ));
        }
    }
    Ok(())
}
