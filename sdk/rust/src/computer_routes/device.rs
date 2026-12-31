//! Ed25519 client adapter. The caller supplies a device key from secure storage
//! and pins learned during explicit enrollment, never from route discovery.
use async_trait::async_trait;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::signature::{Ed25519KeyPair, KeyPair};
use talos_types::{
    RouteFailureKind as Failure, RouteKind, RouteSessionChallengeRequest,
    RouteSessionChallengeResponse,
};
use uuid::Uuid;

use super::proof::{
    derive_host_key_ref, sha256_base64url, verify_host_challenge_proof, HostChallengeTranscript,
    RequestDeviceProof, SessionCreateDeviceProof, DEVICE_PROOF_VERSION_V1,
};
use super::{RemotePlatformAdapter, RequestProofInput, SessionProofInput};

pub struct EnrolledDevice {
    pair: Ed25519KeyPair,
    computer: String,
    host_key: String,
    direct: Option<String>,
    tunnel_zone: Option<String>,
}

fn now() -> Result<i64, Failure> {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .map_err(|_| Failure::FreshnessExpired)
}

impl EnrolledDevice {
    pub fn new(
        pkcs8: &[u8],
        approved_device_id: &str,
        computer: String,
        host_key: String,
        direct: Option<String>,
        tunnel_zone: Option<String>,
    ) -> Result<Self, Failure> {
        let pair = Ed25519KeyPair::from_pkcs8(pkcs8).map_err(|_| Failure::AccessDenied)?;
        if derive_host_key_ref(pair.public_key().as_ref()) != approved_device_id
            || computer.trim().is_empty()
            || computer.contains(['\n', '\r'])
            || URL_SAFE_NO_PAD
                .decode(&host_key)
                .map_or(true, |key| key.len() != 32)
        {
            return Err(Failure::AccessDenied);
        }
        if let Some(origin) = direct.as_ref() {
            talos_types::validate_https_origin(origin, RouteKind::Direct)
                .map_err(|_| Failure::OriginOrPeerMismatch)?;
        }
        if let Some(zone) = tunnel_zone.as_ref() {
            if !zone.contains('.') || zone.contains(':') {
                return Err(Failure::OriginOrPeerMismatch);
            }
            talos_types::validate_https_origin(&format!("https://{zone}"), RouteKind::Tunnel)
                .map_err(|_| Failure::OriginOrPeerMismatch)?;
        }
        Ok(Self {
            pair,
            computer,
            host_key,
            direct,
            tunnel_zone,
        })
    }

    pub(crate) fn verify_scope(&self, computer: &str, device: &str) -> Result<(), Failure> {
        if self.computer != computer
            || derive_host_key_ref(self.pair.public_key().as_ref()) != device
        {
            return Err(Failure::AccessDenied);
        }
        Ok(())
    }

    fn verify_origin(&self, origin: &str, kind: RouteKind) -> Result<(), Failure> {
        let allowed = match kind {
            RouteKind::Direct => self.direct.as_deref() == Some(origin),
            RouteKind::Tunnel => origin
                .strip_prefix("https://tl-")
                .and_then(|s| s.split_once('.'))
                .is_some_and(|(label, zone)| {
                    self.tunnel_zone.as_deref() == Some(zone)
                        && label.len() == 32
                        && label
                            .bytes()
                            .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
                }),
            RouteKind::Native => false,
        };
        allowed.then_some(()).ok_or(Failure::OriginOrPeerMismatch)
    }
}

#[async_trait]
impl RemotePlatformAdapter for EnrolledDevice {
    async fn check_lan_eligibility(&self, origin: &str) -> Result<(), Failure> {
        if self.direct.is_none() {
            return Err(Failure::DirectUnsupported);
        }
        self.verify_origin(origin, RouteKind::Direct)
    }

    async fn verify_host_challenge(
        &self,
        q: &RouteSessionChallengeRequest,
        r: &RouteSessionChallengeResponse,
        key: &str,
        kind: RouteKind,
        now_secs: i64,
    ) -> Result<(), Failure> {
        self.verify_origin(&q.intended_origin, kind)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(&self.host_key)
            .map_err(|_| Failure::HostProofInvalid)?;
        if derive_host_key_ref(&bytes) != key
            || r.host_key_ref != key
            || self.computer != q.computer_id
            || q.computer_id != r.computer_id
            || q.client_nonce != r.client_nonce
            || q.host_incarnation != r.host_incarnation
            || q.route_id != r.route_id
            || q.binding_revision != r.binding_revision
            || r.expires_at <= now_secs
            || r.expires_at > now_secs.saturating_add(60)
        {
            return Err(Failure::HostProofInvalid);
        }
        verify_host_challenge_proof(
            &self.host_key,
            &HostChallengeTranscript {
                challenge_id: r.challenge_id.clone(),
                client_nonce: q.client_nonce.clone(),
                intended_origin: q.intended_origin.clone(),
                computer_id: q.computer_id.clone(),
                host_incarnation: q.host_incarnation.clone(),
                route_id: q.route_id.clone(),
                route_kind: kind,
                binding_revision: q.binding_revision,
                host_key_ref: key.into(),
                expires_at: r.expires_at,
            },
            &r.host_proof,
        )
        .map_err(|_| Failure::HostProofInvalid)
    }

    async fn sign_session_proof(&self, i: &SessionProofInput) -> Result<String, Failure> {
        self.verify_scope(&i.computer_id, &i.device_key_id)?;
        self.verify_origin(&i.intended_origin, i.route_kind)?;
        let issued_at = now()?;
        SessionCreateDeviceProof {
            version: DEVICE_PROOF_VERSION_V1,
            challenge_id: i.challenge_id.clone(),
            client_nonce: i.client_nonce.clone(),
            computer_id: i.computer_id.clone(),
            host_incarnation: i.host_incarnation.clone(),
            route_id: i.route_id.clone(),
            route_kind: i.route_kind,
            origin: i.intended_origin.clone(),
            binding_revision: i.binding_revision,
            device_key_id: i.device_key_id.clone(),
            grant_sha256: sha256_base64url(i.grant_token.as_bytes()),
            target_session_id: i.target_session_id.clone(),
            requested_operations: i.requested_operations.clone(),
            issued_at,
            expires_at: issued_at + 30,
            nonce: Uuid::new_v4().to_string(),
            signature: String::new(),
        }
        .sign_and_encode(&self.pair)
        .map_err(|_| Failure::AccessDenied)
    }

    async fn sign_request_proof(&self, i: &RequestProofInput) -> Result<String, Failure> {
        self.verify_scope(&i.computer_id, &i.device_key_id)?;
        let issued_at = now()?;
        let nonce = Uuid::new_v4().to_string();
        if i.route_kind == RouteKind::Native {
            let msg = talos_types::native_request_transcript(
                &i.computer_id,
                &i.device_key_id,
                issued_at,
                &nonce,
                &i.request_path,
            );
            let signature = self.pair.sign(msg.as_bytes());
            return Ok(format!(
                "v2.{}.{issued_at}.{nonce}.{}",
                URL_SAFE_NO_PAD.encode(self.pair.public_key().as_ref()),
                URL_SAFE_NO_PAD.encode(signature.as_ref())
            ));
        }
        self.verify_origin(&i.origin, i.route_kind)?;
        RequestDeviceProof {
            version: DEVICE_PROOF_VERSION_V1,
            route_session_id: i.route_session_id.clone(),
            device_key_id: i.device_key_id.clone(),
            computer_id: i.computer_id.clone(),
            route_id: i.route_id.clone(),
            route_kind: i.route_kind,
            origin: i.origin.clone(),
            request_path: i.request_path.clone(),
            operation: i.operation,
            target_session_id: i.target_session_id.clone(),
            issued_at,
            expires_at: issued_at + 30,
            nonce,
            signature: String::new(),
        }
        .sign_and_encode(&self.pair)
        .map_err(|_| Failure::AccessDenied)
    }
}
