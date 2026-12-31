//! Automatic device enrollment belongs to authenticated route discovery.
//! An ID identifies a public key. Only a live Cloud identity plus its signed
//! device proof, authorized for this Computer, can activate that key.
use std::collections::HashMap;
use std::sync::Arc;

use axum::extract::{Path, State};
use axum::http::HeaderMap;
use axum::response::Response;
use talos_error::{ErrorCode, TalosError, TalosResult};

use super::{single_header_value, RouteControl};
use crate::control::CurrentProofRef;
use crate::http::{no_store_success, ApiError, AuthIdentity, ConnectionsServer};
use crate::store::devices::Devices;

pub(crate) const AUTO_PREFIX: &str = "ed25519-pub:";
const MAX_CACHED_SESSIONS: usize = 16_384;

#[derive(Default)]
pub(super) struct AccessCache {
    // A cache hit only avoids a SQLite lookup. Live authorization and
    // revocation are verified on every use, including cached resolves.
    sessions: std::sync::Mutex<HashMap<String, (String, String)>>,
    mutations: tokio::sync::Mutex<()>,
}

fn denied() -> TalosError {
    TalosError::new(ErrorCode::PermissionDenied, "Device registration denied.")
}

fn devices<'a>(
    control: &'a RouteControl,
    server: &'a ConnectionsServer,
    owner: &'a str,
) -> Devices<'a> {
    Devices {
        pool: server.directory().store().pool(),
        issuer: control.issuer(),
        owner,
    }
}

impl AccessCache {
    fn matches(&self, fingerprint: &str, owner: &str, key: &str) -> TalosResult<bool> {
        let sessions = self.sessions.lock().expect("device access cache");
        match sessions.get(fingerprint) {
            Some((user, id)) if user == owner && id == key => Ok(true),
            Some(_) => Err(denied()),
            None => Ok(false),
        }
    }

    fn remember(&self, fingerprint: &str, owner: &str, key: &str) {
        let mut sessions = self.sessions.lock().expect("device access cache");
        if sessions.len() >= MAX_CACHED_SESSIONS {
            sessions.clear();
        }
        sessions.insert(fingerprint.to_owned(), (owner.to_owned(), key.to_owned()));
    }
}

impl RouteControl {
    // Only a signed resolve may enroll. An operation must present the same
    // login and device even after an eviction. Approval is checked separately.
    pub(crate) async fn verify_device_binding(
        &self,
        server: &ConnectionsServer,
        owner: &str,
        key: &str,
        proof: &CurrentProofRef,
    ) -> TalosResult<()> {
        let fingerprint = proof.fingerprint();
        if key.starts_with(AUTO_PREFIX) && !self.access.matches(fingerprint, owner, key)? {
            devices(self, server, owner)
                .verify_binding(key, fingerprint)
                .await?;
            self.access.remember(fingerprint, owner, key);
        }
        Ok(())
    }

    pub(super) async fn register_device(
        &self,
        server: &ConnectionsServer,
        headers: &HeaderMap,
        owner: &str,
        target: &str,
        key: &str,
        proof: &CurrentProofRef,
    ) -> TalosResult<()> {
        let signed = single_header_value(headers, "x-talos-device-proof")?.ok_or_else(denied)?;
        let fingerprint = proof.fingerprint();
        self.device_proofs.verify(
            target,
            key,
            signed,
            &format!("talos.device-access.v1.{fingerprint}"),
        )?;
        let cache = &self.access;
        let cached = || cache.matches(fingerprint, owner, key);
        if !cached()? {
            let _guard = cache.mutations.lock().await;
            if !cached()? {
                proof
                    .verify_current(chrono::Utc::now().timestamp(), owner)
                    .map_err(|_| denied())?;
                if self.is_proof_revoked(fingerprint) {
                    return Err(denied());
                }
                devices(self, server, owner)
                    .enroll(key, fingerprint, proof.token_expiration()?)
                    .await?;
                if self.is_proof_revoked(fingerprint) {
                    return Err(denied());
                }
                self.approve_device(owner, key)?;
                cache.remember(fingerprint, owner, key);
            }
        }
        self.check_device_approved(owner, key)
    }
}

pub(super) async fn list(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let control = server.route_control().ok_or_else(denied)?;
    let (proof, _) = control.verify_live_proof(&server, &headers, &identity)?;
    let entries = devices(&control, &server, &identity.user_id)
        .list(proof.fingerprint())
        .await?;
    Ok(no_store_success(serde_json::json!({"devices":entries})))
}

pub(super) async fn revoke(
    State(server): State<Arc<ConnectionsServer>>,
    AuthIdentity(identity): AuthIdentity,
    headers: HeaderMap,
    Path(key): Path<String>,
) -> Result<Response, ApiError> {
    let control = server.route_control().ok_or_else(denied)?;
    if !key.starts_with(AUTO_PREFIX) || key.len() > 80 {
        return Err(denied().into());
    }
    // Complete both durable and in-memory revocation if the caller disconnects.
    tokio::spawn(async move {
        let _guard = control.access.mutations.lock().await;
        let (proof, _) = control.verify_live_proof(&server, &headers, &identity)?;
        devices(&control, &server, &identity.user_id)
            .revoke(&key, proof.fingerprint())
            .await?;
        control.revoke_device(&identity.user_id, &key);
        Ok::<_, TalosError>(())
    })
    .await
    .map_err(|err| TalosError::internal_with_source("Device revocation interrupted.", err))??;
    Ok(no_store_success(serde_json::json!({"revoked":true})))
}
