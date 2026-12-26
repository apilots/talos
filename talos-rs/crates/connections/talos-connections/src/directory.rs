use std::collections::HashMap;
use std::sync::{Arc, Weak};

use base64::Engine;
use rand::RngCore;
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq;
use talos_auth::Actor;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_relay_server::{RelayAuthority, RelayLeasePrincipal, RelayPresence};
use talos_types::{
    ComputerListRequest, ComputerListResponse, ConnectionAuth, ConnectionHeartbeatResponse,
    ConnectionLeaseResponse, ConnectionRegisterRequest, ConnectionUnregisterResponse,
    ConnectionVerifyResponse, CreateNodeRequest, CreatedNode, DeleteComputerResponse,
    NodeCredential, NodeHealth, NodeInfo, NodeMode, NodeStatus, RenameComputerRequest,
    SetComputerStatusRequest,
};
use tokio::sync::{watch, Mutex, OwnedMutexGuard};
use tokio_util::sync::CancellationToken;

use crate::store::{ConnectionsStore, StoredNode};

pub const LEASE_SECONDS: i64 = 90;
pub const HEARTBEAT_INTERVAL_SECS: u64 = 15;
pub const RENEW_BEFORE_SECS: u64 = 30;

pub type RevocationCallback = Arc<dyn Fn(&str) + Send + Sync>;

struct LiveLease {
    lease_token_hash: [u8; 32],
    cancellation: CancellationToken,
    deadline_tx: watch::Sender<tokio::time::Instant>,
}

#[derive(Clone)]
pub struct ConnectionsDirectory {
    store: ConnectionsStore,
    leases: Arc<Mutex<HashMap<String, LiveLease>>>,
    lifecycle_locks: Arc<Mutex<HashMap<String, Weak<Mutex<()>>>>>,
    revocation_callback: Option<RevocationCallback>,
    presence: RelayPresence,
}

impl ConnectionsDirectory {
    pub fn new(store: ConnectionsStore, presence: RelayPresence) -> Self {
        Self {
            store,
            leases: Arc::new(Mutex::new(HashMap::new())),
            lifecycle_locks: Arc::new(Mutex::new(HashMap::new())),
            revocation_callback: None,
            presence,
        }
    }

    pub fn presence(&self) -> &RelayPresence {
        &self.presence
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
        let relay_connected = self.presence.is_connected(&node.node_id);
        let leases = self.leases.lock().await;
        is_node_online(
            &node,
            leases.get(&node.node_id),
            relay_connected,
            now_secs(),
        )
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
        let (nodes, next_cursor, total) = self
            .store
            .list_owner_nodes(&actor.user_id, request.query.as_deref(), cursor, limit)
            .await?;

        let now = now_secs();
        let leases = self.leases.lock().await;
        let data = nodes
            .into_iter()
            .map(|node| {
                let connected = self.presence.is_connected(&node.node_id);
                let online = is_node_online(&node, leases.get(&node.node_id), connected, now);
                to_node_info(node, online)
            })
            .collect();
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
        let node = self.store.get_node(node_id).await?.ok_or_else(not_found)?;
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
        let saved = self
            .store
            .save_lease(
                &node.node_id,
                &lease_token_hash,
                lease_expires_at,
                request.system_info.as_ref(),
                true,
                now,
            )
            .await?;

        let deadline = deadline_from_unix_secs(lease_expires_at);
        self.install_live_lease(&saved.node_id, lease_token_hash, deadline)
            .await;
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
        let saved = self
            .store
            .save_lease(
                &node.node_id,
                &lease_hash,
                lease_expires_at,
                None,
                false,
                now,
            )
            .await?;

        // Keep existing live CancellationToken intact so active Relay sockets stay connected.
        let deadline = deadline_from_unix_secs(lease_expires_at);
        self.renew_or_install_live_lease(&saved.node_id, lease_hash, deadline)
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
        let (node, lease_hash, now) = self.authenticate_db_lease(lease).await?;
        let (_cancellation, _deadline) = self.lookup_live_lease(&node.node_id, &lease_hash).await?;
        let lease_expires_at = node.lease_expires_at.ok_or_else(unauthenticated)?;
        self.store
            .record_heartbeat(&node.node_id, health, now)
            .await?;
        Ok(ConnectionHeartbeatResponse { lease_expires_at })
    }

    pub async fn unregister(
        &self,
        lease: &ConnectionAuth,
    ) -> TalosResult<ConnectionUnregisterResponse> {
        let _guard = self.acquire_lifecycle_lock(&lease.node_id).await;
        let (node, _lease_hash, now) = self.authenticate_db_lease(lease).await?;
        self.store.clear_lease(&node.node_id, now).await?;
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

    async fn install_live_lease(
        &self,
        node_id: &str,
        lease_token_hash: [u8; 32],
        deadline: tokio::time::Instant,
    ) -> CancellationToken {
        let token = CancellationToken::new();
        let (deadline_tx, _) = watch::channel(deadline);
        let mut leases = self.leases.lock().await;
        if let Some(prev) = leases.insert(
            node_id.to_string(),
            LiveLease {
                lease_token_hash,
                cancellation: token.clone(),
                deadline_tx,
            },
        ) {
            prev.cancellation.cancel();
        }
        token
    }

    async fn renew_or_install_live_lease(
        &self,
        node_id: &str,
        lease_token_hash: [u8; 32],
        deadline: tokio::time::Instant,
    ) -> TalosResult<CancellationToken> {
        let mut leases = self.leases.lock().await;
        if let Some(live) = leases
            .get(node_id)
            .filter(|live| bool::from(live.lease_token_hash.ct_eq(&lease_token_hash)))
        {
            if live.cancellation.is_cancelled() {
                return Err(unauthenticated());
            }
            live.deadline_tx.send_replace(deadline);
            return Ok(live.cancellation.clone());
        }
        let token = CancellationToken::new();
        let (deadline_tx, _) = watch::channel(deadline);
        if let Some(prev) = leases.insert(
            node_id.to_string(),
            LiveLease {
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
        let leases = self.leases.lock().await;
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
        if let Some(live) = self.leases.lock().await.get(node_id) {
            live.deadline_tx.send_replace(deadline);
        }
    }

    #[cfg(test)]
    pub async fn has_live_lease_for_test(&self, node_id: &str) -> bool {
        self.leases.lock().await.contains_key(node_id)
    }

    async fn cancel_live_lease(&self, node_id: &str) {
        if let Some(prev) = self.leases.lock().await.remove(node_id) {
            prev.cancellation.cancel();
        }
    }

    fn notify_revoked(&self, node_id: &str) {
        if let Some(ref callback) = self.revocation_callback {
            callback(node_id);
        }
    }

    async fn project_node_info(&self, node: StoredNode) -> NodeInfo {
        let relay_connected = self.presence.is_connected(&node.node_id);
        let leases = self.leases.lock().await;
        let online = is_node_online(
            &node,
            leases.get(&node.node_id),
            relay_connected,
            now_secs(),
        );
        to_node_info(node, online)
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

#[async_trait::async_trait]
impl RelayAuthority for ConnectionsDirectory {
    async fn authenticate_lease(&self, auth: &ConnectionAuth) -> TalosResult<RelayLeasePrincipal> {
        let (node, lease_hash, _now) = self.authenticate_db_lease(auth).await?;
        let (cancellation, deadline) = self.lookup_live_lease(&node.node_id, &lease_hash).await?;
        Ok(RelayLeasePrincipal {
            node_id: node.node_id,
            owner_user_id: node.owner_user_id,
            cancellation,
            deadline,
        })
    }

    async fn revalidate_connection(
        &self,
        auth: &ConnectionAuth,
    ) -> TalosResult<RelayLeasePrincipal> {
        let principal = self.authenticate_lease(auth).await?;
        if principal.node_id != auth.node_id {
            return Err(unauthenticated());
        }
        Ok(principal)
    }

    async fn lock_lifecycle(&self, node_id: &str) -> Box<dyn Send + Sync> {
        Box::new(self.acquire_lifecycle_lock(node_id).await)
    }

    async fn authorize_target(&self, actor: &Actor, computer_id: &str) -> TalosResult<()> {
        ensure_actor(actor)?;
        let node = self
            .store
            .get_node(computer_id)
            .await?
            .ok_or_else(not_found)?;
        if node.revoked {
            return Err(not_found());
        }
        if node.owner_user_id != actor.user_id {
            return Err(TalosError::new(
                ErrorCode::PermissionDenied,
                "Only the Computer owner may access this Computer.",
            ));
        }
        if node.status != NodeStatus::Enabled {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Computer is disabled.",
            ));
        }
        Ok(())
    }
}

fn heartbeat_is_recent(last_heartbeat_at: Option<i64>, now: i64) -> bool {
    last_heartbeat_at
        .is_some_and(|heartbeat| heartbeat <= now && now.saturating_sub(heartbeat) < 30)
}

fn is_node_online(
    node: &StoredNode,
    live: Option<&LiveLease>,
    relay_connected: bool,
    now: i64,
) -> bool {
    if !relay_connected
        || node.revoked
        || node.status != NodeStatus::Enabled
        || node.health != NodeHealth::Healthy
        || node.lease_expires_at.is_none_or(|exp| exp <= now)
        || !heartbeat_is_recent(node.last_heartbeat_at, now)
    {
        return false;
    }
    let Some(stored_hash) = node.lease_token_hash.as_deref() else {
        return false;
    };
    let Some(live) = live else {
        return false;
    };
    !live.cancellation.is_cancelled()
        && stored_hash.len() == live.lease_token_hash.len()
        && bool::from(stored_hash.ct_eq(&live.lease_token_hash))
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

fn not_found() -> TalosError {
    TalosError::new(ErrorCode::ResourceNotFound, "Computer not found.")
}
