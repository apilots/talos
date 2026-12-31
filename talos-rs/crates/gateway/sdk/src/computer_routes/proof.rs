//! Shared Host and client Ed25519 transcripts and proof envelopes.
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use ring::signature::{Ed25519KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::fmt;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{RouteKind, RouteOperation};

const ED25519_PUBLIC_KEY_LEN: usize = 32;
const ED25519_SIGNATURE_LEN: usize = 64;

/// Protocol version encoded in v1 device proof envelopes.
pub const DEVICE_PROOF_VERSION_V1: u32 = 1;
/// Maximum accepted encoded length for a wire device proof envelope.
pub const MAX_ENCODED_DEVICE_PROOF_BYTES: usize = 4096;
/// Maximum accepted length for a per-proof replay nonce.
pub const MAX_PROOF_NONCE_BYTES: usize = 128;

const HOST_CHALLENGE_DOMAIN: &[u8] = b"talos.route.host-challenge.v1\0";
const DEVICE_SESSION_CREATE_DOMAIN: &[u8] = b"talos.route.device-session-create.v1\0";
const DEVICE_REQUEST_DOMAIN: &[u8] = b"talos.route.device-request.v1\0";
/// Compute raw SHA-256 digest bytes.
pub fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    let mut hasher = Sha256::new();
    hasher.update(input);
    let digest = hasher.finalize();
    let mut out = [0u8; 32];
    out.copy_from_slice(&digest);
    out
}

/// Compute URL-safe unpadded base64 SHA-256 digest string.
pub fn sha256_base64url(input: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(sha256_bytes(input))
}

/// Derive the canonical `hostKeyRef` from a 32-byte Ed25519 public key.
pub fn derive_host_key_ref(public_key: &[u8]) -> String {
    let digest = sha256_bytes(public_key);
    format!("ed25519:{}", URL_SAFE_NO_PAD.encode(&digest[..16]))
}

/// Canonical Host challenge transcript signed by the Host's verification key.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HostChallengeTranscript {
    pub challenge_id: String,
    pub client_nonce: String,
    pub intended_origin: String,
    pub computer_id: String,
    pub host_incarnation: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub binding_revision: u64,
    pub host_key_ref: String,
    pub expires_at: i64,
}

impl HostChallengeTranscript {
    /// Produce an injective, domain-separated byte encoding for signing and verification.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut writer = TranscriptWriter::new(HOST_CHALLENGE_DOMAIN);
        writer.write_str(&self.challenge_id);
        writer.write_str(&self.client_nonce);
        writer.write_str(&self.intended_origin);
        writer.write_str(&self.computer_id);
        writer.write_str(&self.host_incarnation);
        writer.write_str(&self.route_id);
        writer.write_route_kind(self.route_kind);
        writer.write_u64(self.binding_revision);
        writer.write_str(&self.host_key_ref);
        writer.write_i64(self.expires_at);
        writer.finish()
    }
}

/// Verify an Ed25519 Host challenge proof against a base64url-encoded 32-byte public key.
pub fn verify_host_challenge_proof(
    host_verification_key: &str,
    transcript: &HostChallengeTranscript,
    host_proof: &str,
) -> TalosResult<()> {
    let public_key = decode_fixed_base64url::<ED25519_PUBLIC_KEY_LEN>(
        host_verification_key,
        "Invalid Host verification public key.",
    )?;
    let signature = decode_fixed_base64url::<ED25519_SIGNATURE_LEN>(
        host_proof,
        "Invalid Host challenge proof encoding.",
    )?;
    UnparsedPublicKey::new(&ED25519, &public_key)
        .verify(&transcript.canonical_bytes(), &signature)
        .map_err(|_| {
            TalosError::new(
                ErrorCode::PermissionDenied,
                "Host challenge Ed25519 proof verification failed.",
            )
        })
}

/// Signed device proof envelope carried in `CreateRouteSessionRequest.device_proof`.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SessionCreateDeviceProof {
    pub version: u32,
    pub challenge_id: String,
    pub client_nonce: String,
    pub computer_id: String,
    pub host_incarnation: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub origin: String,
    pub binding_revision: u64,
    pub device_key_id: String,
    pub grant_sha256: String,
    pub target_session_id: String,
    pub requested_operations: Vec<RouteOperation>,
    pub issued_at: i64,
    pub expires_at: i64,
    pub nonce: String,
    pub signature: String,
}

impl fmt::Debug for SessionCreateDeviceProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SessionCreateDeviceProof")
            .field("version", &self.version)
            .field("computer_id", &self.computer_id)
            .field("route_id", &self.route_id)
            .field("route_kind", &self.route_kind)
            .field("binding_revision", &self.binding_revision)
            .field("device_key_id", &self.device_key_id)
            .field("target_session_id", &self.target_session_id)
            .field("requested_operations", &self.requested_operations)
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .field("signature", &"[REDACTED]")
            .finish()
    }
}

impl SessionCreateDeviceProof {
    /// Produce the injective domain-separated byte transcript signed by the device key.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut writer = TranscriptWriter::new(DEVICE_SESSION_CREATE_DOMAIN);
        writer.write_u32(self.version);
        writer.write_str(&self.challenge_id);
        writer.write_str(&self.client_nonce);
        writer.write_str(&self.computer_id);
        writer.write_str(&self.host_incarnation);
        writer.write_str(&self.route_id);
        writer.write_route_kind(self.route_kind);
        writer.write_str(&self.origin);
        writer.write_u64(self.binding_revision);
        writer.write_str(&self.device_key_id);
        writer.write_str(&self.grant_sha256);
        writer.write_str(&self.target_session_id);
        writer.write_operations(&self.requested_operations);
        writer.write_i64(self.issued_at);
        writer.write_i64(self.expires_at);
        writer.write_str(&self.nonce);
        writer.finish()
    }

    /// Encode this signed proof as a compact base64url JSON wire string.
    pub fn encode_wire(&self) -> TalosResult<String> {
        let json = serde_json::to_vec(self).map_err(|error| {
            TalosError::internal_with_source("Encode session create device proof.", error)
        })?;
        Ok(URL_SAFE_NO_PAD.encode(json))
    }

    /// Decode a wire string from `CreateRouteSessionRequest.device_proof`.
    pub fn decode_wire(encoded: &str) -> TalosResult<Self> {
        decode_wire_json(encoded, "Session create device proof is invalid.")
    }

    /// Decode the base64url Ed25519 signature bytes.
    pub fn signature_bytes(&self) -> TalosResult<Vec<u8>> {
        URL_SAFE_NO_PAD.decode(&self.signature).map_err(|_| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Session create device proof signature encoding is invalid.",
            )
        })
    }

    /// Sign this proof with an Ed25519 keypair and return the wire-encoded string.
    pub fn sign_and_encode(mut self, key_pair: &Ed25519KeyPair) -> TalosResult<String> {
        let sig = key_pair.sign(&self.canonical_bytes());
        self.signature = URL_SAFE_NO_PAD.encode(sig.as_ref());
        self.encode_wire()
    }
}

/// Signed per-request device proof envelope carried in `x-talos-device-proof`.
#[derive(Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct RequestDeviceProof {
    pub version: u32,
    pub route_session_id: String,
    pub device_key_id: String,
    pub computer_id: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub origin: String,
    pub request_path: String,
    pub operation: RouteOperation,
    pub target_session_id: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub nonce: String,
    pub signature: String,
}

impl fmt::Debug for RequestDeviceProof {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("RequestDeviceProof")
            .field("version", &self.version)
            .field("route_session_id", &self.route_session_id)
            .field("device_key_id", &self.device_key_id)
            .field("computer_id", &self.computer_id)
            .field("route_id", &self.route_id)
            .field("route_kind", &self.route_kind)
            .field("request_path", &self.request_path)
            .field("operation", &self.operation)
            .field("target_session_id", &self.target_session_id)
            .field("issued_at", &self.issued_at)
            .field("expires_at", &self.expires_at)
            .field("signature", &"[REDACTED]")
            .finish()
    }
}

impl RequestDeviceProof {
    /// Produce the injective domain-separated byte transcript signed by the device key.
    pub fn canonical_bytes(&self) -> Vec<u8> {
        let mut writer = TranscriptWriter::new(DEVICE_REQUEST_DOMAIN);
        writer.write_u32(self.version);
        writer.write_str(&self.route_session_id);
        writer.write_str(&self.device_key_id);
        writer.write_str(&self.computer_id);
        writer.write_str(&self.route_id);
        writer.write_route_kind(self.route_kind);
        writer.write_str(&self.origin);
        writer.write_str(&self.request_path);
        writer.write_operation(self.operation);
        writer.write_str(&self.target_session_id);
        writer.write_i64(self.issued_at);
        writer.write_i64(self.expires_at);
        writer.write_str(&self.nonce);
        writer.finish()
    }

    /// Encode this signed proof as a compact base64url JSON wire string.
    pub fn encode_wire(&self) -> TalosResult<String> {
        let json = serde_json::to_vec(self).map_err(|error| {
            TalosError::internal_with_source("Encode per-request device proof.", error)
        })?;
        Ok(URL_SAFE_NO_PAD.encode(json))
    }

    /// Decode a wire string from `x-talos-device-proof`.
    pub fn decode_wire(encoded: &str) -> TalosResult<Self> {
        decode_wire_json(encoded, "Per-request device proof is invalid.")
    }

    /// Decode the base64url Ed25519 signature bytes.
    pub fn signature_bytes(&self) -> TalosResult<Vec<u8>> {
        URL_SAFE_NO_PAD.decode(&self.signature).map_err(|_| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Per-request device proof signature encoding is invalid.",
            )
        })
    }

    /// Sign this proof with an Ed25519 keypair and return the wire-encoded string.
    pub fn sign_and_encode(mut self, key_pair: &Ed25519KeyPair) -> TalosResult<String> {
        let sig = key_pair.sign(&self.canonical_bytes());
        self.signature = URL_SAFE_NO_PAD.encode(sig.as_ref());
        self.encode_wire()
    }
}

fn decode_wire_json<T: for<'de> Deserialize<'de>>(
    encoded: &str,
    message: &'static str,
) -> TalosResult<T> {
    if encoded.is_empty() || encoded.len() > MAX_ENCODED_DEVICE_PROOF_BYTES {
        return Err(TalosError::new(ErrorCode::Unauthenticated, message));
    }
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| TalosError::new(ErrorCode::Unauthenticated, message))?;
    serde_json::from_slice(&bytes).map_err(|_| TalosError::new(ErrorCode::Unauthenticated, message))
}

fn decode_fixed_base64url<const N: usize>(
    encoded: &str,
    message: &'static str,
) -> TalosResult<[u8; N]> {
    let bytes = URL_SAFE_NO_PAD
        .decode(encoded)
        .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, message))?;
    bytes
        .try_into()
        .map_err(|_| TalosError::new(ErrorCode::InvalidRequest, message))
}

struct TranscriptWriter {
    buf: Vec<u8>,
}

impl TranscriptWriter {
    fn new(domain: &[u8]) -> Self {
        let mut buf = Vec::with_capacity(256);
        buf.extend_from_slice(domain);
        Self { buf }
    }

    fn write_str(&mut self, value: &str) {
        let len = u32::try_from(value.len()).unwrap_or(u32::MAX);
        self.buf.extend_from_slice(&len.to_be_bytes());
        self.buf.extend_from_slice(value.as_bytes());
    }

    fn write_u32(&mut self, value: u32) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    fn write_u64(&mut self, value: u64) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    fn write_i64(&mut self, value: i64) {
        self.buf.extend_from_slice(&value.to_be_bytes());
    }

    fn write_route_kind(&mut self, kind: RouteKind) {
        let tag = match kind {
            RouteKind::Native => "native",
            RouteKind::Direct => "direct",
            RouteKind::Tunnel => "tunnel",
        };
        self.write_str(tag);
    }

    fn write_operation(&mut self, operation: RouteOperation) {
        let tag = match operation {
            RouteOperation::SessionDetailRead => "sessionDetailRead",
            RouteOperation::SessionActiveTurnRead => "sessionActiveTurnRead",
            RouteOperation::ComputerRequest => "computerRequest",
            RouteOperation::SessionQueueRead => "sessionQueueRead",
            RouteOperation::SessionHistoryRead => "sessionHistoryRead",
            RouteOperation::SessionEventsSubscribe => "sessionEventsSubscribe",
            RouteOperation::SessionTimelineRecoveryRead => "sessionTimelineRecoveryRead",
        };
        self.write_str(tag);
    }

    fn write_operations(&mut self, operations: &[RouteOperation]) {
        let len = u32::try_from(operations.len()).unwrap_or(u32::MAX);
        self.buf.extend_from_slice(&len.to_be_bytes());
        for &operation in operations {
            self.write_operation(operation);
        }
    }

    fn finish(self) -> Vec<u8> {
        self.buf
    }
}
