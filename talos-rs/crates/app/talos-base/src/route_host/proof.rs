//! Ed25519 Host challenge proofs, stateless challenge tokens, and fail-closed
//! device proof verification for feat-075 restricted Host ingress.

use std::collections::HashMap;
use std::fmt;
use std::sync::{Arc, RwLock};

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine as _;
use ring::hmac::{self, Key as HmacKey, HMAC_SHA256};
use ring::rand::{SecureRandom, SystemRandom};
use ring::signature::{Ed25519KeyPair, KeyPair, UnparsedPublicKey, ED25519};
use serde::{Deserialize, Serialize};

use subtle::ConstantTimeEq;
use talos_error::{ErrorCode, TalosError, TalosResult};
pub use talos_sdk::computer_routes::proof::*;
use talos_types::computer_routes::RouteKind;

const STATELESS_CHALLENGE_PREFIX: &str = "rch1.";
const ED25519_PUBLIC_KEY_LEN: usize = 32;
const ED25519_SIGNATURE_LEN: usize = 64;

/// Constant-time byte slice equality backed by `subtle`.
pub fn constant_time_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && bool::from(a.ct_eq(b))
}

/// Narrow Host challenge signing boundary.
pub trait HostProofSigner: Send + Sync {
    fn host_key_ref(&self) -> &str;
    fn host_verification_key(&self) -> &str;
    fn sign_challenge(&self, transcript: &HostChallengeTranscript) -> TalosResult<String>;
}

/// Production Ed25519 Host challenge signer backed by `ring`.
/// Private key material is never exposed in `Debug`.
pub struct Ed25519HostProofSigner {
    key_pair: Ed25519KeyPair,
    host_key_ref: String,
    host_verification_key: String,
}

impl fmt::Debug for Ed25519HostProofSigner {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ed25519HostProofSigner")
            .field("host_key_ref", &self.host_key_ref)
            .field("host_verification_key", &self.host_verification_key)
            .finish()
    }
}

impl Ed25519HostProofSigner {
    /// Generate a fresh ephemeral Ed25519 keypair for the current Host incarnation.
    pub fn generate() -> TalosResult<Self> {
        let rng = SystemRandom::new();
        let pkcs8 = Ed25519KeyPair::generate_pkcs8(&rng)
            .map_err(|_| TalosError::internal("Failed to generate Ed25519 Host proof keypair."))?;
        Self::from_pkcs8(pkcs8.as_ref())
    }

    /// Construct a signer from PKCS#8 DER bytes.
    pub fn from_pkcs8(pkcs8_bytes: &[u8]) -> TalosResult<Self> {
        let key_pair = Ed25519KeyPair::from_pkcs8(pkcs8_bytes).map_err(|_| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "Invalid PKCS#8 Ed25519 Host proof key.",
            )
        })?;
        let public_key = key_pair.public_key().as_ref();
        let host_key_ref = derive_host_key_ref(public_key);
        let host_verification_key = URL_SAFE_NO_PAD.encode(public_key);
        Ok(Self {
            key_pair,
            host_key_ref,
            host_verification_key,
        })
    }

    /// Raw 32-byte Ed25519 public key.
    pub fn public_key_bytes(&self) -> &[u8] {
        self.key_pair.public_key().as_ref()
    }
}

impl HostProofSigner for Ed25519HostProofSigner {
    fn host_key_ref(&self) -> &str {
        &self.host_key_ref
    }

    fn host_verification_key(&self) -> &str {
        &self.host_verification_key
    }

    fn sign_challenge(&self, transcript: &HostChallengeTranscript) -> TalosResult<String> {
        let signature = self.key_pair.sign(&transcript.canonical_bytes());
        Ok(URL_SAFE_NO_PAD.encode(signature.as_ref()))
    }
}

/// Stateless challenge token payload protected by an ephemeral per-Host HMAC-SHA256 key.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(crate) struct ChallengeTokenPayload {
    pub challenge_nonce_id: String,
    pub client_nonce: String,
    pub intended_origin: String,
    pub computer_id: String,
    pub host_incarnation: String,
    pub route_id: String,
    pub route_kind: RouteKind,
    pub binding_revision: u64,
    pub expires_at: i64,
}

/// Stateless HMAC-SHA256 codec for `challenge_id` tokens so `POST /v1/route-sessions/challenge`
/// allocates no server-side state until a verified exchange occurs.
pub(crate) struct ChallengeTokenCodec {
    key: HmacKey,
}

impl fmt::Debug for ChallengeTokenCodec {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ChallengeTokenCodec")
            .field("key", &"[REDACTED]")
            .finish()
    }
}

impl ChallengeTokenCodec {
    pub(crate) fn generate() -> TalosResult<Self> {
        let mut secret = [0u8; 32];
        SystemRandom::new().fill(&mut secret).map_err(|_| {
            TalosError::internal("Failed to generate stateless challenge HMAC key.")
        })?;
        Ok(Self {
            key: HmacKey::new(HMAC_SHA256, &secret),
        })
    }

    pub(crate) fn seal(&self, payload: &ChallengeTokenPayload) -> TalosResult<String> {
        let json = serde_json::to_vec(payload).map_err(|error| {
            TalosError::internal_with_source("Encode challenge token payload.", error)
        })?;
        let payload_b64 = URL_SAFE_NO_PAD.encode(json);
        let tag = hmac::sign(&self.key, payload_b64.as_bytes());
        let tag_b64 = URL_SAFE_NO_PAD.encode(tag.as_ref());
        Ok(format!(
            "{STATELESS_CHALLENGE_PREFIX}{payload_b64}.{tag_b64}"
        ))
    }

    pub(crate) fn open(&self, challenge_id: &str) -> TalosResult<ChallengeTokenPayload> {
        let Some(body) = challenge_id.strip_prefix(STATELESS_CHALLENGE_PREFIX) else {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Challenge token format is invalid.",
            ));
        };
        let Some((payload_b64, tag_b64)) = body.split_once('.') else {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Challenge token is malformed.",
            ));
        };
        if payload_b64.is_empty() || tag_b64.is_empty() || tag_b64.contains('.') {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Challenge token contains unexpected segments.",
            ));
        }
        let tag_bytes = URL_SAFE_NO_PAD.decode(tag_b64).map_err(|_| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Challenge token MAC encoding is invalid.",
            )
        })?;
        hmac::verify(&self.key, payload_b64.as_bytes(), &tag_bytes).map_err(|_| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Challenge token authentication failed.",
            )
        })?;
        let payload_bytes = URL_SAFE_NO_PAD.decode(payload_b64).map_err(|_| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Challenge token payload encoding is invalid.",
            )
        })?;
        serde_json::from_slice(&payload_bytes).map_err(|_| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Challenge token payload could not be decoded.",
            )
        })
    }
}

/// Fail-closed device public key directory for Ed25519 verification.
pub trait DevicePublicKeyStore: Send + Sync {
    fn public_key_for_device(&self, device_key_id: &str) -> Option<[u8; ED25519_PUBLIC_KEY_LEN]>;
}

/// In-memory Ed25519 device public key store. Starts empty and fails closed on
/// unknown or revoked device keys.
#[derive(Debug, Default)]
pub struct InMemoryDeviceKeyStore {
    keys: RwLock<HashMap<String, [u8; ED25519_PUBLIC_KEY_LEN]>>,
}

impl InMemoryDeviceKeyStore {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn register_key(
        &self,
        device_key_id: impl Into<String>,
        public_key: [u8; ED25519_PUBLIC_KEY_LEN],
    ) -> TalosResult<()> {
        let device_key_id = device_key_id.into();
        if device_key_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "Device key ID must not be empty.",
            ));
        }
        let mut guard = self.keys.write().expect("device key store poisoned");
        guard.insert(device_key_id, public_key);
        Ok(())
    }

    pub fn register_base64url_key(
        &self,
        device_key_id: impl Into<String>,
        public_key_b64: &str,
    ) -> TalosResult<()> {
        let key = decode_fixed_base64url::<ED25519_PUBLIC_KEY_LEN>(
            public_key_b64,
            "Invalid Ed25519 device public key.",
        )?;
        self.register_key(device_key_id, key)
    }

    pub fn revoke_key(&self, device_key_id: &str) -> bool {
        let mut guard = self.keys.write().expect("device key store poisoned");
        guard.remove(device_key_id).is_some()
    }
}

impl DevicePublicKeyStore for InMemoryDeviceKeyStore {
    fn public_key_for_device(&self, device_key_id: &str) -> Option<[u8; ED25519_PUBLIC_KEY_LEN]> {
        let guard = self.keys.read().expect("device key store poisoned");
        guard.get(device_key_id).copied()
    }
}

/// Narrow device signature verification boundary with no permissive default.
pub trait DeviceProofVerifier: Send + Sync {
    fn verify_device_signature(
        &self,
        device_key_id: &str,
        message: &[u8],
        signature: &[u8],
    ) -> TalosResult<()>;
}

/// Production fail-closed Ed25519 device proof verifier backed by `ring`.
pub struct Ed25519DeviceProofVerifier {
    key_store: Arc<dyn DevicePublicKeyStore>,
}

impl fmt::Debug for Ed25519DeviceProofVerifier {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Ed25519DeviceProofVerifier").finish()
    }
}

impl Ed25519DeviceProofVerifier {
    pub fn new(key_store: Arc<dyn DevicePublicKeyStore>) -> Self {
        Self { key_store }
    }
}

impl DeviceProofVerifier for Ed25519DeviceProofVerifier {
    fn verify_device_signature(
        &self,
        device_key_id: &str,
        message: &[u8],
        signature: &[u8],
    ) -> TalosResult<()> {
        if device_key_id.trim().is_empty() {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Device key ID is required.",
            ));
        }
        // Automatic device IDs carry their verification key. This proof
        // establishes possession only. Session admission still requires an
        // exact Control grant, live authorization coverage and revocation.
        let key = if let Some(raw) = device_key_id.strip_prefix("ed25519-pub:") {
            decode_fixed_base64url::<ED25519_PUBLIC_KEY_LEN>(raw, "Invalid device public key.").ok()
        } else {
            self.key_store.public_key_for_device(device_key_id)
        };
        let public_key = key.ok_or_else(|| {
            TalosError::new(
                ErrorCode::Unauthenticated,
                "Unknown or revoked device verification key.",
            )
        })?;
        if signature.len() != ED25519_SIGNATURE_LEN {
            return Err(TalosError::new(
                ErrorCode::Unauthenticated,
                "Device proof signature length is invalid.",
            ));
        }
        UnparsedPublicKey::new(&ED25519, &public_key)
            .verify(message, signature)
            .map_err(|_| {
                TalosError::new(
                    ErrorCode::Unauthenticated,
                    "Device proof Ed25519 signature verification failed.",
                )
            })
    }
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
