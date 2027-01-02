//! Verify the public path to the exact restricted listener without sending credentials.
//! Only the operator-approved managed DNS zone may be used. Pin the vetted answer
//! for one request so a second resolution cannot redirect it to a private service.

use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::computer_routes::{
    validate_https_origin, RouteKind, RouteSessionChallengeRequest, RouteSessionChallengeResponse,
    PATH_ROUTE_SESSION_CHALLENGE,
};
use talos_types::ApiResponse;
use tokio::sync::Notify;
use tokio::time::{sleep, timeout, Instant};

use super::listener_limits::register_local_edge_probe;
use super::{verify_host_challenge_proof, HostChallengeTranscript, DEFAULT_CHALLENGE_TTL};
use crate::connector_supervisor::ManagedConnectorTarget;

const CHECK_TIMEOUT: Duration = Duration::from_secs(4);
const RENEW_AFTER: Duration = Duration::from_secs(90);
const VALID_FOR: Duration = Duration::from_secs(120);
const MAX_RESPONSE: usize = 16 * 1024;

pub(super) struct EdgeIdentity {
    pub zone: String,
    pub computer: String,
    pub key_ref: String,
    pub verification_key: String,
}

impl EdgeIdentity {
    pub fn validate(&self) -> TalosResult<()> {
        if !self.zone.contains('.') || self.zone.contains(':') || self.zone.len() > 217 {
            return Err(invalid_target());
        }
        validate_https_origin(&format!("https://{}", self.zone), RouteKind::Tunnel)
            .map_err(|_| invalid_target())
    }

    fn hostname<'a>(&self, origin: &'a str) -> TalosResult<&'a str> {
        validate_https_origin(origin, RouteKind::Tunnel).map_err(|_| invalid_target())?;
        let host = origin.strip_prefix("https://").ok_or_else(invalid_target)?;
        let (label, zone) = host.split_once('.').ok_or_else(invalid_target)?;
        if zone != self.zone
            || !label.strip_prefix("tl-").is_some_and(|id| {
                id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
            })
        {
            return Err(invalid_target());
        }
        Ok(host)
    }
}

fn invalid_target() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "Unexpected managed Tunnel hostname or zone.",
    )
}

// Conservative public-unicast subset. Exclude special-use, documentation,
// transition and mapped ranges, even if the approved zone returns such an answer.
fn public_address(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, c, _] = v4.octets();
            !matches!(a, 0 | 10 | 127 | 224..=255)
                && !matches!(
                    (a, b),
                    (100, 64..=127) | (169, 254) | (172, 16..=31) | (192, 168) | (198, 18..=19)
                )
                && !matches!(
                    (a, b, c),
                    (192, 0, 0 | 2) | (192, 88, 99) | (198, 51, 100) | (203, 0, 113)
                )
        }
        IpAddr::V6(v6) => {
            let [a, b, ..] = v6.segments();
            (0x2000..=0x3fff).contains(&a)
                && !matches!(
                    (a, b),
                    (0x2001, 0..=0x1ff | 0xdb8) | (0x2002, _) | (0x3fff, 0..=0xfff)
                )
        }
    }
}

#[derive(Default)]
struct ProofState {
    generation: u64,
    verified_at: Option<Instant>,
}

pub(super) struct EdgeProbe {
    identity: Arc<EdgeIdentity>,
    binding: RouteSessionChallengeRequest,
    trigger: Arc<Notify>,
    reset: Notify,
    state: Mutex<ProofState>,
}

impl EdgeProbe {
    pub fn new(
        identity: Arc<EdgeIdentity>,
        target: &ManagedConnectorTarget,
        trigger: Arc<Notify>,
    ) -> TalosResult<Self> {
        identity.hostname(&target.origin)?;
        Ok(Self {
            binding: RouteSessionChallengeRequest {
                client_nonce: String::new(),
                computer_id: identity.computer.clone(),
                intended_origin: target.origin.clone(),
                host_incarnation: target.host_incarnation.clone(),
                route_id: target.allocation_id.clone(),
                binding_revision: target.binding_revision,
            },
            identity,
            trigger,
            reset: Notify::new(),
            state: Mutex::new(ProofState::default()),
        })
    }

    pub fn ready(&self) -> bool {
        self.state
            .lock()
            .expect("edge readiness")
            .verified_at
            .is_some_and(|at| at.elapsed() < VALID_FOR)
    }

    pub fn disconnected(&self) {
        let mut state = self.state.lock().expect("edge readiness");
        state.generation = state.generation.wrapping_add(1);
        if state.verified_at.take().is_some() {
            self.trigger.notify_one();
            self.reset.notify_one();
        }
    }

    fn record_result(&self, generation: u64, valid: bool) -> bool {
        let mut state = self.state.lock().expect("edge readiness");
        let valid = valid && generation == state.generation;
        if state.verified_at.is_some() != valid {
            self.trigger.notify_one();
        }
        state.verified_at = valid.then(Instant::now);
        valid
    }

    // The connector worker polls this future alongside child exit, stop and
    // lease revocation. A failed check never extends a previously valid proof.
    pub async fn monitor(&self, metrics: &reqwest::Client, endpoint: &str) {
        let mut retry = Duration::from_secs(1);
        loop {
            let generation = self.state.lock().expect("edge readiness").generation;
            let ok = super::cloudflared::is_ready(metrics, endpoint).await
                && matches!(timeout(CHECK_TIMEOUT, self.probe()).await, Ok(Some(())))
                && super::cloudflared::is_ready(metrics, endpoint).await;
            let ok = self.record_result(generation, ok);
            let delay = if ok {
                retry = Duration::from_secs(1);
                RENEW_AFTER
            } else {
                let delay = retry;
                retry = (retry * 2).min(Duration::from_secs(30));
                delay
            };
            tokio::select! {
                _ = self.reset.notified() => {},
                _ = sleep(delay) => {},
            }
        }
    }

    async fn probe(&self) -> Option<()> {
        let hostname = self.identity.hostname(&self.binding.intended_origin).ok()?;
        let addresses: Vec<_> = tokio::net::lookup_host((hostname, 443))
            .await
            .ok()?
            .filter(|address| public_address(address.ip()))
            .take(8)
            .collect();
        if addresses.is_empty() {
            return None;
        }
        let host = hostname.to_owned();
        let client = tokio::task::spawn_blocking(move || {
            client_builder().resolve_to_addrs(&host, &addresses).build()
        })
        .await
        .ok()?
        .ok()?;
        self.challenge(&client).await
    }

    async fn challenge(&self, client: &reqwest::Client) -> Option<()> {
        let hostname = self.identity.hostname(&self.binding.intended_origin).ok()?;
        let probe_registration = register_local_edge_probe(hostname, CHECK_TIMEOUT)?;
        let mut request = self.binding.clone();
        request.client_nonce = uuid::Uuid::new_v4().to_string();
        let send_result = client
            .post(format!(
                "{}{PATH_ROUTE_SESSION_CHALLENGE}",
                request.intended_origin
            ))
            .header(
                probe_registration.header_name(),
                probe_registration.header_value(),
            )
            .json(&request)
            .send()
            .await;
        drop(probe_registration);
        let mut response = send_result.ok()?;
        if response.status() != reqwest::StatusCode::OK {
            return None;
        }
        let mut bytes = Vec::new();
        while let Some(chunk) = response.chunk().await.ok()? {
            if chunk.len() > MAX_RESPONSE - bytes.len() {
                return None;
            }
            bytes.extend_from_slice(&chunk);
        }
        let ApiResponse::Success { data } =
            serde_json::from_slice::<ApiResponse<RouteSessionChallengeResponse>>(&bytes).ok()?
        else {
            return None;
        };
        let now = chrono::Utc::now().timestamp();
        if data.challenge_id.trim().is_empty()
            || data.client_nonce != request.client_nonce
            || data.computer_id != request.computer_id
            || data.host_incarnation != request.host_incarnation
            || data.route_id != request.route_id
            || data.binding_revision != request.binding_revision
            || data.host_key_ref != self.identity.key_ref
            || data.expires_at <= now
            || data.expires_at > now + DEFAULT_CHALLENGE_TTL.as_secs() as i64
        {
            return None;
        }
        let transcript = HostChallengeTranscript {
            challenge_id: data.challenge_id,
            client_nonce: request.client_nonce,
            intended_origin: request.intended_origin,
            computer_id: request.computer_id,
            host_incarnation: request.host_incarnation,
            route_id: request.route_id,
            route_kind: RouteKind::Tunnel,
            binding_revision: request.binding_revision,
            host_key_ref: data.host_key_ref,
            expires_at: data.expires_at,
        };
        verify_host_challenge_proof(
            &self.identity.verification_key,
            &transcript,
            &data.host_proof,
        )
        .ok()
    }
}

fn client_builder() -> reqwest::ClientBuilder {
    reqwest::Client::builder()
        .no_proxy()
        .https_only(true)
        .redirect(reqwest::redirect::Policy::none())
        .timeout(CHECK_TIMEOUT)
}
