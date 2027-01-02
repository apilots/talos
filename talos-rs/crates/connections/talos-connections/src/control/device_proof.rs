//! Device possession and replay protection at the Connections HTTP boundary.
//! The Relay sees only the authorized request, never the signature or Cloud token.
use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::http::{header, Request};
use axum::response::Response;
use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine as _};
use futures_util::StreamExt;
use ring::signature::{UnparsedPublicKey, ED25519};
use sha2::{Digest, Sha256};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::{RelayAttachment, RelayAuthority};
use talos_types::{computer_request_binding, native_request_transcript, PublicForwarderKind};
use tokio_util::sync::CancellationToken;
use uuid::Uuid;

use crate::control::CurrentProofRef;
use crate::http::{actor_from_identity, ConnectionsServer};
use crate::http_routes::{
    single_header_value, RouteControl, HEADER_DEVICE_KEY_ID, HEADER_NEGOTIATED_NATIVE_FALLBACK,
};
use talos_auth::Actor;

const PROOF: &str = "x-talos-device-proof";
const TTL: i64 = 30;
const SKEW: i64 = 5;
const MAX_NONCES: usize = 1_000_000;
const MAX_BODY: usize = 64 * 1024 * 1024;
const GLOBAL_BODY_BUDGET: usize = 2 * MAX_BODY;
const INITIAL_BODY_CHUNK: usize = 4096;

fn denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Invalid or expired device proof.",
    )
}

fn buffer_full() -> TalosError {
    TalosError::new(
        ErrorCode::ServiceUnavailable,
        "Native request buffer is full.",
    )
}

#[derive(Default)]
struct Nonces {
    live: HashSet<Uuid>,
    expiry: VecDeque<(i64, Uuid)>,
}

impl Nonces {
    fn consume(&mut self, nonce: Uuid, now: i64) -> TalosResult<()> {
        while self.expiry.front().is_some_and(|(until, _)| *until < now) {
            if let Some((_, id)) = self.expiry.pop_front() {
                self.live.remove(&id);
            }
        }
        if self.live.len() >= MAX_NONCES || !self.live.insert(nonce) {
            return Err(denied());
        }
        self.expiry.push_back((now + TTL + SKEW, nonce));
        Ok(())
    }
}

#[derive(Default)]
struct BodyBudgetState {
    global_used: usize,
    accounts: HashMap<String, usize>,
}

struct BodyBudget {
    global_limit: usize,
    account_limit: usize,
    state: Mutex<BodyBudgetState>,
}

impl BodyBudget {
    fn new(global_limit: usize, account_limit: usize) -> Self {
        Self {
            global_limit,
            account_limit,
            state: Mutex::default(),
        }
    }

    fn try_reserve(&self, account: &str, amount: usize) -> TalosResult<()> {
        if amount == 0 {
            return Ok(());
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let next_global = state
            .global_used
            .checked_add(amount)
            .filter(|&next| next <= self.global_limit)
            .ok_or_else(buffer_full)?;
        let current_account = state.accounts.get(account).copied().unwrap_or(0);
        let next_account = current_account
            .checked_add(amount)
            .filter(|&next| next <= self.account_limit)
            .ok_or_else(buffer_full)?;
        state.global_used = next_global;
        if let Some(used) = state.accounts.get_mut(account) {
            *used = next_account;
        } else {
            state.accounts.insert(account.to_owned(), next_account);
        }
        Ok(())
    }

    fn release(&self, account: &str, amount: usize) {
        if amount == 0 {
            return;
        }
        let mut state = self.state.lock().unwrap_or_else(|e| e.into_inner());
        debug_assert!(state.global_used >= amount);
        state.global_used = state.global_used.saturating_sub(amount);
        if let Some(used) = state.accounts.get_mut(account) {
            debug_assert!(*used >= amount);
            *used = used.saturating_sub(amount);
            if *used == 0 {
                state.accounts.remove(account);
            }
        }
        if state.accounts.is_empty() && state.accounts.capacity() > 64 {
            state.accounts.shrink_to_fit();
        }
    }
}

struct BodyPermit {
    budget: Arc<BodyBudget>,
    account: String,
    reserved: usize,
}

impl BodyPermit {
    fn empty(budget: Arc<BodyBudget>) -> Self {
        Self {
            budget,
            account: String::new(),
            reserved: 0,
        }
    }

    fn reserved(&self) -> usize {
        self.reserved
    }

    fn reserve_more(&mut self, account: &str, amount: usize) -> TalosResult<()> {
        if amount == 0 {
            return Ok(());
        }
        debug_assert!(self.reserved == 0 || self.account == account);
        self.budget.try_reserve(account, amount)?;
        if self.reserved == 0 {
            self.account.clear();
            self.account.push_str(account);
        }
        self.reserved += amount;
        Ok(())
    }
}

impl Drop for BodyPermit {
    fn drop(&mut self) {
        if self.reserved > 0 {
            self.budget.release(&self.account, self.reserved);
        }
    }
}

pub(crate) struct DeviceProofs {
    nonces: Mutex<Nonces>,
    bytes: Arc<BodyBudget>,
}

// Keep the reservation with the backing storage, including slices held by
// a slow forwarder. Completing admission must not free the buffer budget.
struct ReservedBody {
    data: Bytes,
    _permit: BodyPermit,
}

impl AsRef<[u8]> for ReservedBody {
    fn as_ref(&self) -> &[u8] {
        &self.data
    }
}

impl Default for DeviceProofs {
    fn default() -> Self {
        Self {
            nonces: Mutex::default(),
            bytes: Arc::new(BodyBudget::new(GLOBAL_BODY_BUDGET, MAX_BODY)),
        }
    }
}

/// An unattached or expired Host may still have a usable Direct endpoint.
/// Keep account authorization and the offline projection in Control.
pub(crate) async fn native_attachment(
    server: &ConnectionsServer,
    actor: &Actor,
    computer: &str,
) -> TalosResult<Option<RelayAttachment>> {
    match server.relay().attachment(actor, computer).await {
        Err(error) if error.error_code() == ErrorCode::ServiceUnavailable => {
            server.directory().authorize_target(actor, computer).await?;
            Ok(None)
        }
        other => other,
    }
}

pub(crate) fn native_attachment_incarnation(attachment: &RelayAttachment) -> String {
    format!("relay:{}", attachment.id())
}

#[derive(Clone)]
enum TargetFence {
    Published {
        lease_cancel: CancellationToken,
        incarnation_cancel: CancellationToken,
    },
    Attached {
        attachment: RelayAttachment,
        lease_cancel: CancellationToken,
    },
}

#[derive(Clone)]
pub(crate) struct Admission {
    control: Arc<RouteControl>,
    account: String,
    key: String,
    generation: u64,
    epoch: String,
    deployment: u64,
    computer: String,
    incarnation: String,
    target: TargetFence,
    proof: CurrentProofRef,
}

/// A new proof, approval generation or authority epoch invalidates old grants.
/// The route and short-lived session deliberately do not partition resources.
pub(super) struct ResourceAuthority<'a> {
    pub epoch: &'a str,
    pub deployment: u64,
    pub computer: &'a str,
    pub incarnation: &'a str,
}

pub(super) fn access_scope(
    issuer: &str,
    account: &str,
    key: &str,
    generation: u64,
    proof: &CurrentProofRef,
    target: ResourceAuthority<'_>,
) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(b"talos-resource-scope-v1");
    hash.update(generation.to_be_bytes());
    hash.update(target.deployment.to_be_bytes());
    for field in [
        issuer,
        account,
        key,
        proof.fingerprint(),
        target.epoch,
        target.computer,
        target.incarnation,
    ] {
        hash.update((field.len() as u64).to_be_bytes());
        hash.update(field.as_bytes());
    }
    hash.finalize().into()
}

impl Admission {
    pub(crate) fn valid(&self) -> bool {
        let now = chrono::Utc::now().timestamp();
        let target_valid = match &self.target {
            TargetFence::Published {
                lease_cancel,
                incarnation_cancel,
            } => {
                !lease_cancel.is_cancelled()
                    && !incarnation_cancel.is_cancelled()
                    && self
                        .control
                        .host_state_snapshot(&self.computer)
                        .is_some_and(|host| host.host_incarnation == self.incarnation)
            }
            TargetFence::Attached {
                attachment,
                lease_cancel,
            } => {
                !lease_cancel.is_cancelled()
                    && attachment.active()
                    && self.control.host_state_snapshot(&self.computer).is_none()
            }
        };
        target_valid
            && self.deployment == self.control.deployment_revision()
            && self.epoch == self.control.authority_epoch()
            && self.proof.verify_current(now, &self.account).is_ok()
            && !self.control.is_proof_revoked(self.proof.fingerprint())
            && self
                .control
                .authority()
                .verify_device_approved(self.control.issuer(), &self.account, &self.key)
                .is_ok_and(|generation| generation == self.generation)
    }

    pub(crate) async fn revoked(&self) {
        // Subscribe before checking so replacement cannot race an idle stream.
        let Some(mut changes) = self.control.authority().device_changes(
            self.control.issuer(),
            &self.account,
            &self.key,
        ) else {
            return;
        };
        while self.valid() {
            match &self.target {
                TargetFence::Published {
                    lease_cancel,
                    incarnation_cancel,
                } => {
                    tokio::select! {
                        () = lease_cancel.cancelled() => return,
                        () = incarnation_cancel.cancelled() => return,
                        changed = changes.changed() => if changed.is_err() { return; },
                        // The account token can expire without a control-plane event.
                        () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
                }
                TargetFence::Attached {
                    attachment,
                    lease_cancel,
                } => {
                    tokio::select! {
                        () = lease_cancel.cancelled() => return,
                        () = attachment.cancelled() => return,
                        changed = changes.changed() => if changed.is_err() { return; },
                        // The account token can expire or host route-state can be published.
                        () = tokio::time::sleep(Duration::from_secs(1)) => {}
                    }
                }
            }
        }
    }

    pub(crate) fn lifetime(&self) -> talos_relay_server::RelayStreamLifetime {
        let guard = self.clone();
        talos_relay_server::RelayStreamLifetime(Arc::new(move || {
            let guard = guard.clone();
            Box::pin(async move { guard.revoked().await })
        }))
    }

    pub(crate) fn guard(self, response: Response) -> Response {
        let (parts, body) = response.into_parts();
        // A revoked download must not look like a successfully completed short file.
        let revoked = Box::pin(async move { self.revoked().await });
        let stream = futures_util::stream::try_unfold(
            (body.into_data_stream(), revoked),
            |(mut body, mut revoked)| async move {
                tokio::select! {
                    biased;
                    () = &mut revoked => Err(axum::Error::new(denied())),
                    chunk = body.next() => chunk.transpose().map(|item| item.map(|bytes| (bytes, (body, revoked)))),
                }
            },
        );
        Response::from_parts(parts, Body::from_stream(stream))
    }
}

impl RouteControl {
    pub(crate) async fn admit_signed_request(
        self: &Arc<Self>,
        server: &ConnectionsServer,
        computer: &str,
        request: &mut Request<Body>,
    ) -> TalosResult<(Actor, Admission)> {
        let control = Arc::clone(self);
        let headers = request.headers();
        let identity = server.authenticate_identity(headers).await?;
        if !matches!(
            single_header_value(headers, HEADER_NEGOTIATED_NATIVE_FALLBACK)?,
            Some("native" | "lan-miss")
        ) || headers.contains_key("x-talos-route-session")
            || headers.contains_key("x-talos-route-operation")
            || headers.contains_key(header::CONTENT_ENCODING)
        {
            return Err(denied());
        }
        let key = single_header_value(headers, HEADER_DEVICE_KEY_ID)?
            .ok_or_else(denied)?
            .to_owned();
        let generation = control
            .authority()
            .verify_device_approved(control.issuer(), &identity.user_id, &key)
            .map_err(|_| denied())?;
        let (proof_ref, _) = control.verify_live_proof(server, headers, &identity)?;
        control
            .verify_device_binding(server, &identity.user_id, &key, &proof_ref)
            .await?;
        let epoch = control.authority_epoch();
        let deployment = control.deployment_revision();
        let actor = actor_from_identity(identity);
        // ConnectionsRelayAuthority checks the target against the attached lease before dispatch.
        let proof = single_header_value(headers, PROOF)?
            .filter(|p| p.len() <= 256)
            .ok_or_else(denied)?
            .to_owned();
        let length = single_header_value(headers, "content-length")?
            .map(|n| n.parse::<usize>().map_err(|_| denied()))
            .transpose()?;
        let limit = if matches!(request.method().as_str(), "GET" | "HEAD") {
            0
        } else {
            length.unwrap_or(MAX_BODY)
        };
        let (body, permit) = tokio::time::timeout(
            Duration::from_secs(30),
            self.device_proofs
                .read_body(&actor.user_id, std::mem::take(request.body_mut()), limit),
        )
        .await
        .map_err(|_| denied())??;
        if length.is_some_and(|n| n != body.len()) {
            return Err(denied());
        }
        let binding = computer_request_binding(
            request.method().as_str(),
            request.uri().path_and_query().ok_or_else(denied)?.as_str(),
            &body,
            single_header_value(request.headers(), "content-type")?.unwrap_or_default(),
            single_header_value(request.headers(), "range")?.unwrap_or_default(),
        );
        self.device_proofs
            .verify(computer, &key, &proof, &binding)?;
        let now = chrono::Utc::now().timestamp();
        let principal_valid = deployment == control.deployment_revision()
            && epoch == control.authority_epoch()
            && proof_ref.verify_current(now, &actor.user_id).is_ok()
            && !control.is_proof_revoked(proof_ref.fingerprint())
            && control
                .authority()
                .verify_device_approved(control.issuer(), &actor.user_id, &key)
                .is_ok_and(|current| current == generation);
        if !principal_valid {
            return Err(denied());
        }
        // Prefer the shared Host identity across Direct and Native. A Native-only
        // Host needs no LAN listener or additional route-state publication.
        let published = self.host_state_snapshot(computer);
        let (incarnation, target) =
            if let Some(host) = published.filter(|h| !h.host_incarnation.trim().is_empty()) {
                (
                    host.host_incarnation,
                    TargetFence::Published {
                        lease_cancel: host.lease_cancel,
                        incarnation_cancel: host.incarnation_cancel,
                    },
                )
            } else if self.public_forwarder() == PublicForwarderKind::Native {
                let attachment = native_attachment(server, &actor, computer).await?;
                let lease = server
                    .directory()
                    .demand_lease(computer, &actor.user_id)
                    .await;
                let Some((attachment, (_, lease_cancel))) = attachment
                    .zip(lease)
                    .filter(|(a, (_, cancel))| a.active() && !cancel.is_cancelled())
                else {
                    return Err(TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Personal computer product connection is unavailable.",
                    ));
                };
                (
                    native_attachment_incarnation(&attachment),
                    TargetFence::Attached {
                        attachment,
                        lease_cancel,
                    },
                )
            } else {
                server
                    .directory()
                    .authorize_target(&actor, computer)
                    .await?;
                return Err(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Host route-state has not been published for this Computer.",
                ));
            };
        let admission = Admission {
            control,
            account: actor.user_id.clone(),
            key,
            generation,
            epoch,
            deployment,
            computer: computer.to_owned(),
            incarnation,
            target,
            proof: proof_ref,
        };
        if !admission.valid() {
            return Err(denied());
        }
        if let TargetFence::Attached { attachment, .. } = &admission.target {
            request.extensions_mut().insert(attachment.clone());
        }
        for header in [
            PROOF,
            HEADER_NEGOTIATED_NATIVE_FALLBACK,
            HEADER_DEVICE_KEY_ID,
        ] {
            request.headers_mut().remove(header);
        }
        request.headers_mut().remove("idempotency-key");
        *request.body_mut() = if body.is_empty() {
            Body::empty()
        } else {
            Body::from(Bytes::from_owner(ReservedBody {
                data: body,
                _permit: permit,
            }))
        };
        let target = ResourceAuthority {
            epoch: &admission.epoch,
            deployment: admission.deployment,
            computer: &admission.computer,
            incarnation: &admission.incarnation,
        };
        let scope = access_scope(
            self.issuer(),
            &admission.account,
            &admission.key,
            admission.generation,
            &admission.proof,
            target,
        );
        request
            .extensions_mut()
            .insert(talos_app_protocol::relay::AccessScope(scope));
        Ok((actor, admission))
    }
}

impl DeviceProofs {
    async fn read_body(
        &self,
        account: &str,
        body: Body,
        limit: usize,
    ) -> TalosResult<(Bytes, BodyPermit)> {
        if limit > MAX_BODY {
            return Err(denied());
        }
        // Charge allocated capacity incrementally as chunks arrive, even when
        // Content-Length is declared. Never wait for more permits while holding
        // part of the budget for an incomplete upload.
        let mut permit = BodyPermit::empty(Arc::clone(&self.bytes));
        let mut data = Vec::new();
        let mut chunks = body.into_data_stream();
        while let Some(chunk) = chunks.next().await {
            let chunk = chunk.map_err(|_| denied())?;
            if chunk.is_empty() {
                continue;
            }
            let size = data.len().checked_add(chunk.len()).ok_or_else(denied)?;
            if size > limit {
                return Err(denied());
            }
            if size > permit.reserved() {
                let min_chunk = INITIAL_BODY_CHUNK.min(self.bytes.account_limit);
                let capacity = size
                    .checked_next_power_of_two()
                    .unwrap_or(limit)
                    .max(min_chunk)
                    .min(limit);
                permit.reserve_more(account, capacity - permit.reserved())?;
            }
            if size > data.capacity() {
                data.reserve_exact(permit.reserved() - data.len());
            }
            data.extend_from_slice(&chunk);
        }
        Ok((Bytes::from(data), permit))
    }

    pub(crate) fn verify(
        &self,
        computer: &str,
        key: &str,
        proof: &str,
        binding: &str,
    ) -> TalosResult<()> {
        if proof.len() > 256 {
            return Err(denied());
        }
        let mut fields = proof.split('.');
        let (Some("v2"), Some(public), Some(issued), Some(nonce), Some(signature), None) = (
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
            fields.next(),
        ) else {
            return Err(denied());
        };
        let issued = issued.parse::<i64>().map_err(|_| denied())?;
        let nonce = Uuid::parse_str(nonce).map_err(|_| denied())?;
        let public = URL_SAFE_NO_PAD.decode(public).map_err(|_| denied())?;
        let signature = URL_SAFE_NO_PAD.decode(signature).map_err(|_| denied())?;
        let expected = if key.starts_with(crate::http_routes::devices::AUTO_PREFIX) {
            format!(
                "{}{}",
                crate::http_routes::devices::AUTO_PREFIX,
                URL_SAFE_NO_PAD.encode(&public)
            )
        } else {
            format!(
                "ed25519:{}",
                URL_SAFE_NO_PAD.encode(&Sha256::digest(&public)[..16])
            )
        };
        if public.len() != 32 || key != expected {
            return Err(denied());
        }

        let now = chrono::Utc::now().timestamp();
        if !(now - TTL..=now + SKEW).contains(&issued) {
            return Err(denied());
        }
        let transcript =
            native_request_transcript(computer, key, issued, &nonce.to_string(), binding);
        UnparsedPublicKey::new(&ED25519, public)
            .verify(transcript.as_bytes(), &signature)
            .map_err(|_| denied())?;
        self.nonces
            .lock()
            .map_err(|_| denied())?
            .consume(nonce, now)?;

        Ok(())
    }
}

impl Admission {
    pub(crate) fn verify_exchange(
        &self,
        computer: &str,
        uri: &str,
        ticket: &str,
        proof: &str,
        fingerprint: &str,
    ) -> TalosResult<()> {
        if computer != self.computer || self.proof.fingerprint() != fingerprint {
            return Err(denied());
        }
        let binding = computer_request_binding("GET", uri, ticket.as_bytes(), "", "");
        self.control
            .device_proofs
            .verify(computer, &self.key, proof, &binding)?;
        if !self.valid() {
            return Err(denied());
        }
        Ok(())
    }
}

impl RouteControl {
    pub(crate) fn verify_demand_proof(
        &self,
        computer: &str,
        key: &str,
        headers: &axum::http::HeaderMap,
        uri: &axum::http::Uri,
        body: Option<&[u8]>,
    ) -> TalosResult<()> {
        if headers.contains_key(header::CONTENT_ENCODING) || headers.contains_key(header::RANGE) {
            return Err(denied());
        }
        let proof = single_header_value(headers, PROOF)?.ok_or_else(denied)?;
        let binding = computer_request_binding(
            if body.is_some() { "POST" } else { "DELETE" },
            uri.path_and_query().ok_or_else(denied)?.as_str(),
            body.unwrap_or_default(),
            single_header_value(headers, "content-type")?.unwrap_or_default(),
            "",
        );
        self.device_proofs.verify(computer, key, proof, &binding)
    }
}
