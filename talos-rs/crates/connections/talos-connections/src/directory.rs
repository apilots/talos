mod availability;
use availability::{is_node_available, RouteAvailabilitySource};

#[path = "control/directory_authority.rs"]
mod directory_authority;

use std::collections::HashMap;
use std::sync::{Arc, Weak};

use base64::Engine;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::RelayPresence;
use talos_types::{
    ComputerListRequest, ComputerListResponse, ConnectionAuth, ConnectionHeartbeatResponse,
    ConnectionLeaseResponse, ConnectionRegisterRequest, ConnectionUnregisterResponse,
    ConnectionVerifyResponse, CreateNodeRequest, CreatedNode, DeleteComputerResponse,
    NodeCredential, NodeHealth, NodeInfo, NodeMode, NodeStatus, PublicForwarderKind,
    RenameComputerRequest, SetComputerStatusRequest,
};
use tokio::sync::{watch, Mutex, OwnedMutexGuard, RwLock};
use tokio_util::sync::CancellationToken;

use crate::store::{ConnectionsStore, StoredNode};

pub const LEASE_SECONDS: i64 = 90;
pub const HEARTBEAT_INTERVAL_SECS: u64 = 15;
pub const RENEW_BEFORE_SECS: u64 = 30;

pub type RevocationCallback = Arc<dyn Fn(&str) + Send + Sync>;

pub(crate) struct LiveLease {
    pub(crate) owner_user_id: String,
    // Clear before a persisted lifecycle mutation that revokes or replaces the
    // credential. Same-credential lease renewal preserves still-valid admission
    // until atomic replacement after persistence.
    pub(crate) authorized_until: Option<i64>,
    pub(crate) lease_token_hash: [u8; 32],
    pub(crate) cancellation: CancellationToken,
    pub(crate) deadline_tx: watch::Sender<tokio::time::Instant>,
}

#[derive(Clone)]
pub struct ConnectionsDirectory {
    store: ConnectionsStore,
    pub(crate) leases: Arc<RwLock<HashMap<String, LiveLease>>>,
    lifecycle_locks: Arc<Mutex<HashMap<String, Weak<Mutex<()>>>>>,
    revocation_callback: Option<RevocationCallback>,
    presence: RelayPresence,
    route_availability: RouteAvailabilitySource,
}

impl ConnectionsDirectory {
    pub fn new(store: ConnectionsStore, presence: RelayPresence) -> Self {
        Self {
            store,
            leases: Arc::new(RwLock::new(HashMap::new())),
            lifecycle_locks: Arc::new(Mutex::new(HashMap::new())),
            revocation_callback: None,
            presence,
            route_availability: RouteAvailabilitySource::default(),
        }
    }

    pub fn presence(&self) -> &RelayPresence {
        &self.presence
    }

    #[must_use]
    pub(crate) fn with_route_availability(
        mut self,
        public_forwarder: Option<PublicForwarderKind>,
        route_control: Arc<std::sync::RwLock<Option<Arc<crate::http_routes::RouteControl>>>>,
    ) -> Self {
        self.route_availability = RouteAvailabilitySource {
            public_forwarder,
            route_control: Some(route_control),
        };
        self
    }

    #[must_use]
    pub fn with_revocation_callback(mut self, callback: RevocationCallback) -> Self {
        self.revocation_callback = Some(callback);
        self
    }

    pub fn store(&self) -> &ConnectionsStore {
        &self.store
    }

    pub async fn is_online(&self, node_id: &str) -> bool {
        let Ok(Some(node)) = self.store.get_node(node_id).await else {
            return false;
        };
        self.is_stored_node_available(&node).await
    }

    pub async fn create_computer(
        &self,
        actor: &Actor,
        request: CreateNodeRequest,
    ) -> TalosResult<CreatedNode> {
        ensure_actor(actor)?;
        if request
            .owner_user_id
            .as_deref()
            .is_some_and(|owner| owner != actor.user_id)
        {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Computers may only be created for the authenticated owner.",
            ));
        }
        let display_name = normalize_display_name(&request.display_name)?;
        let now = now_secs();
        validate_future_expiry(request.credential_expires_at, now)?;

        let node_id = uuid::Uuid::new_v4().to_string();
        let token = generate_token();
        let stored = StoredNode {
            node_id: node_id.clone(),
            owner_user_id: actor.user_id.clone(),
            display_name,
            status: NodeStatus::Enabled,
            health: NodeHealth::Unknown,
            credential_hash: Some(sha256_bytes(token.as_bytes()).to_vec()),
            credential_expires_at: Some(request.credential_expires_at),
            lease_token_hash: None,
            lease_expires_at: None,
            last_heartbeat_at: None,
            system_info: None,
            created_at: now,
            updated_at: now,
            revoked: false,
        };
        self.store.insert_node(&stored).await?;

        Ok(CreatedNode {
            node: to_node_info(stored, false),
            credential: NodeCredential {
                node_id,
                token,
                expires_at: request.credential_expires_at,
            },
        })
    }

    pub async fn list_computers(
        &self,
        actor: &Actor,
        request: ComputerListRequest,
    ) -> TalosResult<ComputerListResponse> {
        ensure_actor(actor)?;
        let limit = request.limit.unwrap_or(50).clamp(1, 200) as usize;
        let cursor = request.cursor.as_deref().map(decode_cursor).transpose()?;
        let (nodes, next_cursor, total) = if limit == crate::directory_cache::PAGE_SIZE
            && cursor.is_none()
            && request.query.is_none()
        {
            self.store.pages.first(&self.store, &actor.user_id).await?
        } else {
            self.store
                .list_owner_nodes(&actor.user_id, request.query.as_deref(), cursor, limit)
                .await?
        };

        let now = now_secs();
        let now_instant = tokio::time::Instant::now();
        let native_wss_configured = self.route_availability.native_wss_configured();
        let route_control = self.route_availability.current_route_control();
        let leases = self.leases.read().await;
        let route_guard = route_control
            .as_ref()
            .map(|control| control.availability_guard());
        let data = nodes
            .into_iter()
            .map(|node| {
                let connected = native_wss_configured && self.presence.is_connected(&node.node_id);
                let available = is_node_available(
                    &node,
                    leases.get(&node.node_id),
                    connected,
                    route_guard.as_ref(),
                    now,
                    now_instant,
                );
                to_node_info(node, available)
            })
            .collect();
        drop(route_guard);
        drop(leases);

        let next_cursor =
            next_cursor.map(|(created_at, node_id)| encode_cursor(created_at, &node_id));
        Ok(ComputerListResponse {
            data,
            next_cursor,
            total,
        })
    }

    pub async fn get_computer(&self, actor: &Actor, node_id: &str) -> TalosResult<NodeInfo> {
        ensure_actor(actor)?;
        let node = match self.store.pages.detail(&actor.user_id, node_id) {
            Some(node) => node,
            None => self.store.get_node(node_id).await?.ok_or_else(not_found)?,
        };
        if node.revoked || node.owner_user_id != actor.user_id {
            return Err(not_found());
        }
        Ok(self.project_node_info(node).await)
    }

    pub async fn rename_computer(
        &self,
        actor: &Actor,
        request: RenameComputerRequest,
    ) -> TalosResult<NodeInfo> {
        ensure_actor(actor)?;
        let display_name = normalize_display_name(&request.display_name)?;
        let updated = self
            .store
            .rename_node(&actor.user_id, &request.node_id, &display_name, now_secs())
            .await?;
        Ok(self.project_node_info(updated).await)
    }

    pub async fn set_computer_status(
        &self,
        actor: &Actor,
        request: SetComputerStatusRequest,
    ) -> TalosResult<NodeInfo> {
        ensure_actor(actor)?;
        let _guard = self.acquire_lifecycle_lock(&request.node_id).await;
        if request.status == NodeStatus::Disabled {
            self.invalidate_admission(&request.node_id, &actor.user_id)
                .await;
        }
        let updated = self
            .store
            .set_status(&actor.user_id, &request.node_id, request.status, now_secs())
            .await?;
        if request.status == NodeStatus::Disabled {
            self.cancel_live_lease(&request.node_id).await;
            self.notify_revoked(&request.node_id);
        }
        Ok(self.project_node_info(updated).await)
    }

    pub async fn rotate_credential(
        &self,
        actor: &Actor,
        node_id: &str,
        credential_expires_at: i64,
    ) -> TalosResult<NodeCredential> {
        ensure_actor(actor)?;
        let now = now_secs();
        validate_future_expiry(credential_expires_at, now)?;
        let _guard = self.acquire_lifecycle_lock(node_id).await;
        let token = generate_token();
        let hash = sha256_bytes(token.as_bytes());
        self.invalidate_admission(node_id, &actor.user_id).await;
        self.store
            .rotate_credential(&actor.user_id, node_id, &hash, credential_expires_at, now)
            .await?;
        self.cancel_live_lease(node_id).await;
        self.notify_revoked(node_id);
        Ok(NodeCredential {
            node_id: node_id.to_string(),
            token,
            expires_at: credential_expires_at,
        })
    }

    pub async fn delete_computer(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<DeleteComputerResponse> {
        ensure_actor(actor)?;
        let _guard = self.acquire_lifecycle_lock(node_id).await;
        self.invalidate_admission(node_id, &actor.user_id).await;
        if self.store.revoke_node(&actor.user_id, node_id).await? {
            self.cancel_live_lease(node_id).await;
            self.notify_revoked(node_id);
            return Ok(DeleteComputerResponse {
                node_id: node_id.to_string(),
            });
        }
        if self
            .store
            .get_node(node_id)
            .await?
            .is_some_and(|existing| existing.revoked && existing.owner_user_id == actor.user_id)
        {
            self.cancel_live_lease(node_id).await;
            return Ok(DeleteComputerResponse {
                node_id: node_id.to_string(),
            });
        }
        Err(not_found())
    }

    /// Strictly read-only credential check with zero side effects on SQLite, leases, or Relay sockets.
    pub async fn verify_credential(
        &self,
        credential: &ConnectionAuth,
    ) -> TalosResult<ConnectionVerifyResponse> {
        let (node, _now, _cred_exp) = self.authenticate_credential(credential).await?;
        Ok(ConnectionVerifyResponse {
            valid: true,
            node_id: node.node_id,
            owner_user_id: node.owner_user_id,
        })
    }

    pub async fn register(
        &self,
        credential: &ConnectionAuth,
        request: ConnectionRegisterRequest,
    ) -> TalosResult<ConnectionLeaseResponse> {
        if credential.node_id.trim().is_empty() || credential.token.is_empty() {
            return Err(unauthenticated());
        }
        let _guard = self.acquire_lifecycle_lock(&credential.node_id).await;
        let (node, now, cred_exp) = self.authenticate_credential(credential).await?;

        let lease_expires_at = (now + LEASE_SECONDS).min(cred_exp);
        let lease_token = generate_token();
        let lease_token_hash = sha256_bytes(lease_token.as_bytes());
        self.invalidate_admission(&node.node_id, &node.owner_user_id)
            .await;
        let saved = self
            .store
            .save_lease(
                &node,
                &lease_token_hash,
                lease_expires_at,
                request.system_info.as_ref(),
                true,
                now,
            )
            .await?;

        let deadline = deadline_from_unix_secs(lease_expires_at);
        self.renew_or_install_live_lease(&saved, lease_token_hash, deadline)
            .await?;
        self.notify_revoked(&saved.node_id);
        Ok(lease_response(
            saved.node_id,
            saved.owner_user_id,
            lease_token,
            lease_expires_at,
        ))
    }

    async fn authenticate_credential(
        &self,
        credential: &ConnectionAuth,
    ) -> TalosResult<(StoredNode, i64, i64)> {
        if credential.node_id.trim().is_empty() || credential.token.is_empty() {
            return Err(unauthenticated());
        }
        let node = self
            .store
            .get_node(&credential.node_id)
            .await?
            .ok_or_else(unauthenticated)?;
        if node.revoked {
            return Err(unauthenticated());
        }
        let expected_hash = node
            .credential_hash
            .as_deref()
            .ok_or_else(unauthenticated)?;
        let actual_hash = sha256_bytes(credential.token.as_bytes());
        if expected_hash.len() != actual_hash.len()
            || !bool::from(expected_hash.ct_eq(&actual_hash))
        {
            return Err(unauthenticated());
        }
        let now = now_secs();
        let cred_exp = node.credential_expires_at.ok_or_else(unauthenticated)?;
        if cred_exp <= now {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Computer credential has expired.",
            ));
        }
        if node.status != NodeStatus::Enabled {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Computer is disabled.",
            ));
        }
        Ok((node, now, cred_exp))
    }

    pub async fn renew_lease(
        &self,
        lease: &ConnectionAuth,
    ) -> TalosResult<ConnectionLeaseResponse> {
        let _guard = self.acquire_lifecycle_lock(&lease.node_id).await;
        let (node, lease_hash, now) = self.authenticate_db_lease(lease).await?;
        let cred_exp = node.credential_expires_at.ok_or_else(unauthenticated)?;
        if cred_exp <= now {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Computer credential has expired.",
            ));
        }
        let lease_expires_at = (now + LEASE_SECONDS).min(cred_exp);
        {
            let mut leases = self.leases.write().await;
            if let Some(live) = leases.get_mut(&node.node_id) {
                let same_credential = live.owner_user_id == node.owner_user_id
                    && !live.cancellation.is_cancelled()
                    && bool::from(live.lease_token_hash.ct_eq(&lease_hash));
                if !same_credential {
                    live.authorized_until = None;
                }
            }
        }
        let saved = self
            .store
            .save_lease(&node, &lease_hash, lease_expires_at, None, false, now)
            .await?;

        // Keep existing live CancellationToken intact so active Relay sockets stay connected.
        let deadline = deadline_from_unix_secs(lease_expires_at);
        self.renew_or_install_live_lease(&saved, lease_hash, deadline)
            .await?;
        Ok(lease_response(
            saved.node_id,
            saved.owner_user_id,
            lease.token.clone(),
            lease_expires_at,
        ))
    }

    pub async fn heartbeat(
        &self,
        lease: &ConnectionAuth,
        health: NodeHealth,
    ) -> TalosResult<ConnectionHeartbeatResponse> {
        let _guard = self.acquire_lifecycle_lock(&lease.node_id).await;
        let digest = sha256_bytes(lease.token.as_bytes());
        let owner = {
            let leases = self.leases.read().await;
            leases
                .get(&lease.node_id)
                .filter(|live| {
                    !live.cancellation.is_cancelled()
                        && bool::from(live.lease_token_hash.ct_eq(&digest))
                })
                .map(|live| live.owner_user_id.clone())
        };
        if let Some(owner) = owner {
            if let Some(lease_expires_at) = self
                .store
                .record_heartbeat(&lease.node_id, &owner, &digest, health, now_secs())
                .await?
            {
                return Ok(ConnectionHeartbeatResponse { lease_expires_at });
            }
        }
        // A failed conditional update never touches the row. Preserve the
        // existing disabled and expired error codes on the exceptional path.
        self.authenticate_db_lease(lease).await?;
        Err(unauthenticated())
    }

    pub async fn unregister(
        &self,
        lease: &ConnectionAuth,
    ) -> TalosResult<ConnectionUnregisterResponse> {
        let _guard = self.acquire_lifecycle_lock(&lease.node_id).await;
        let (node, _lease_hash, now) = self.authenticate_db_lease(lease).await?;
        self.invalidate_admission(&node.node_id, &node.owner_user_id)
            .await;
        self.store.clear_lease(&node, now).await?;
        self.cancel_live_lease(&node.node_id).await;
        self.notify_revoked(&node.node_id);
        Ok(ConnectionUnregisterResponse { unregistered: true })
    }

    async fn acquire_lifecycle_lock(&self, node_id: &str) -> OwnedMutexGuard<()> {
        let mutex = {
            let mut map = self.lifecycle_locks.lock().await;
            if let Some(existing) = map.get(node_id).and_then(Weak::upgrade) {
                existing
            } else {
                let created = Arc::new(Mutex::new(()));
                if map.len() > 1024 {
                    map.retain(|_, weak| weak.strong_count() > 0);
                }
                map.insert(node_id.to_string(), Arc::downgrade(&created));
                created
            }
        };
        mutex.lock_owned().await
    }

    // Called under the node lifecycle lock before issuing the SQLite write.
    async fn invalidate_admission(&self, node_id: &str, owner: &str) {
        if let Some(live) = self.leases.write().await.get_mut(node_id) {
            if live.owner_user_id == owner {
                live.authorized_until = None;
            }
        }
    }

    async fn renew_or_install_live_lease(
        &self,
        node: &StoredNode,
        lease_token_hash: [u8; 32],
        deadline: tokio::time::Instant,
    ) -> TalosResult<CancellationToken> {
        let node_id = &node.node_id;
        let mut leases = self.leases.write().await;
        if let Some(live) = leases
            .get_mut(node_id)
            .filter(|live| bool::from(live.lease_token_hash.ct_eq(&lease_token_hash)))
        {
            if live.cancellation.is_cancelled() {
                return Err(unauthenticated());
            }
            if live.owner_user_id != node.owner_user_id {
                live.cancellation.cancel();
                return Err(unauthenticated());
            }
            live.authorized_until = node.lease_expires_at;
            live.deadline_tx.send_replace(deadline);
            return Ok(live.cancellation.clone());
        }
        let token = CancellationToken::new();
        let (deadline_tx, _) = watch::channel(deadline);
        if let Some(prev) = leases.insert(
            node_id.to_string(),
            LiveLease {
                owner_user_id: node.owner_user_id.clone(),
                authorized_until: node.lease_expires_at,
                lease_token_hash,
                cancellation: token.clone(),
                deadline_tx,
            },
        ) {
            prev.cancellation.cancel();
        }
        Ok(token)
    }

    async fn lookup_live_lease(
        &self,
        node_id: &str,
        lease_token_hash: &[u8; 32],
    ) -> TalosResult<(CancellationToken, watch::Receiver<tokio::time::Instant>)> {
        let leases = self.leases.read().await;
        let live = leases.get(node_id).ok_or_else(unauthenticated)?;
        if !bool::from(live.lease_token_hash.ct_eq(lease_token_hash))
            || live.cancellation.is_cancelled()
        {
            return Err(unauthenticated());
        }
        Ok((live.cancellation.clone(), live.deadline_tx.subscribe()))
    }

    #[cfg(test)]
    pub async fn set_live_deadline_for_test(&self, node_id: &str, deadline: tokio::time::Instant) {
        if let Some(live) = self.leases.read().await.get(node_id) {
            live.deadline_tx.send_replace(deadline);
        }
    }

    #[cfg(test)]
    pub async fn has_live_lease_for_test(&self, node_id: &str) -> bool {
        self.leases.read().await.contains_key(node_id)
    }

    async fn cancel_live_lease(&self, node_id: &str) {
        if let Some(prev) = self.leases.write().await.remove(node_id) {
            prev.cancellation.cancel();
        }
    }

    fn notify_revoked(&self, node_id: &str) {
        if let Some(ref callback) = self.revocation_callback {
            callback(node_id);
        }
    }

    async fn is_stored_node_available(&self, node: &StoredNode) -> bool {
        let now = now_secs();
        let now_instant = tokio::time::Instant::now();
        let native_wss_configured = self.route_availability.native_wss_configured();
        let route_control = self.route_availability.current_route_control();
        let leases = self.leases.read().await;
        let route_guard = route_control
            .as_ref()
            .map(|control| control.availability_guard());
        let connected = native_wss_configured && self.presence.is_connected(&node.node_id);
        is_node_available(
            node,
            leases.get(&node.node_id),
            connected,
            route_guard.as_ref(),
            now,
            now_instant,
        )
    }

    async fn project_node_info(&self, node: StoredNode) -> NodeInfo {
        let available = self.is_stored_node_available(&node).await;
        to_node_info(node, available)
    }

    async fn authenticate_db_lease(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<(StoredNode, [u8; 32], i64)> {
        if auth.node_id.trim().is_empty() || auth.token.is_empty() {
            return Err(unauthenticated());
        }
        let node = self
            .store
            .get_node(&auth.node_id)
            .await?
            .ok_or_else(unauthenticated)?;
        if node.revoked || node.owner_user_id.trim().is_empty() {
            return Err(unauthenticated());
        }
        let expected = node
            .lease_token_hash
            .as_deref()
            .ok_or_else(unauthenticated)?;
        let actual = sha256_bytes(auth.token.as_bytes());
        if expected.len() != actual.len() || !bool::from(expected.ct_eq(&actual)) {
            return Err(unauthenticated());
        }
        let now = now_secs();
        if node.lease_expires_at.is_none_or(|exp| exp <= now) {
            return Err(TalosError::new(
                ErrorCode::ResourceExpired,
                "Computer lease has expired.",
            ));
        }
        if node.status != NodeStatus::Enabled {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Computer is disabled.",
            ));
        }
        Ok((node, actual, now))
    }
}

fn lease_response(
    node_id: String,
    owner_user_id: String,
    lease_token: String,
    lease_expires_at: i64,
) -> ConnectionLeaseResponse {
    ConnectionLeaseResponse {
        node_id,
        owner_user_id,
        lease_token,
        lease_expires_at,
        heartbeat_interval_secs: HEARTBEAT_INTERVAL_SECS,
        renew_before_secs: RENEW_BEFORE_SECS,
    }
}

fn to_node_info(node: StoredNode, available: bool) -> NodeInfo {
    NodeInfo {
        node_id: node.node_id,
        display_name: node.display_name,
        mode: NodeMode::Remote,
        status: node.status,
        health: node.health,
        lease_expires_at: node.lease_expires_at,
        last_heartbeat_at: node.last_heartbeat_at,
        created_at: node.created_at,
        updated_at: node.updated_at,
        owner_user_id: Some(node.owner_user_id),
        available,
        credential_expires_at: node.credential_expires_at,
        system_info: node.system_info,
    }
}

fn ensure_actor(actor: &Actor) -> TalosResult<()> {
    if actor.auth_disabled || actor.user_id.trim().is_empty() {
        return Err(unauthenticated());
    }
    Ok(())
}

fn validate_future_expiry(expires_at: i64, now: i64) -> TalosResult<()> {
    if expires_at <= now {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Computer credential expiry must be in the future.",
        ));
    }
    Ok(())
}

fn normalize_display_name(raw: &str) -> TalosResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Computer display name is required.",
        ));
    }
    if trimmed.chars().count() > 128 {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Computer display name must be 128 characters or fewer.",
        ));
    }
    Ok(trimmed.to_string())
}

fn encode_cursor(created_at: i64, node_id: &str) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(format!("{created_at}:{node_id}").as_bytes())
}

fn decode_cursor(raw: &str) -> TalosResult<(i64, String)> {
    let invalid = || TalosError::new(ErrorCode::InvalidCursor, "Invalid computer list cursor.");
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .decode(raw)
        .map_err(|_| invalid())?;
    let text = String::from_utf8(bytes).map_err(|_| invalid())?;
    let (created_at, node_id) = text.split_once(':').ok_or_else(invalid)?;
    let created_at = created_at.parse::<i64>().map_err(|_| invalid())?;
    if node_id.is_empty() {
        return Err(invalid());
    }
    Ok((created_at, node_id.to_string()))
}

fn generate_token() -> String {
    let mut bytes = [0u8; 32];
    rand::rngs::OsRng.fill_bytes(&mut bytes);
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn sha256_bytes(input: &[u8]) -> [u8; 32] {
    Sha256::digest(input).into()
}

fn now_secs() -> i64 {
    chrono::Utc::now().timestamp()
}

fn deadline_from_unix_secs(expires_at_secs: i64) -> tokio::time::Instant {
    let now_ms = chrono::Utc::now().timestamp_millis();
    let exp_ms = expires_at_secs.saturating_mul(1000);
    let remaining_ms = exp_ms.saturating_sub(now_ms).max(0) as u64;
    tokio::time::Instant::now() + std::time::Duration::from_millis(remaining_ms)
}

fn unauthenticated() -> TalosError {
    TalosError::new(
        ErrorCode::Unauthenticated,
        "Computer authentication failed.",
    )
}

fn not_owner() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Only the Computer owner may access this Computer.",
    )
}

fn not_found() -> TalosError {
    TalosError::new(ErrorCode::ResourceNotFound, "Computer not found.")
}
