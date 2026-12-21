//! Cloud eligibility for managed lifecycle requests and autonomous dispatch.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum ManagedCaller<'a> {
    Request(&'a Actor),
    Dispatch(&'a str),
}

impl<'a> ManagedCaller<'a> {
    pub(super) fn owner(self) -> &'a str {
        match self {
            Self::Request(actor) => &actor.user_id,
            Self::Dispatch(owner) => owner,
        }
    }

    pub(super) fn authorize(self, managed: &ManagedWorkers) -> TalosResult<()> {
        match self {
            Self::Request(actor) => ensure_managed_worker_access(actor),
            Self::Dispatch(owner) if managed.auth.has_verified_managed_worker_access(owner) => {
                Ok(())
            }
            Self::Dispatch(_) => Err(managed_worker_access_denied()),
        }
    }
}

impl AgentNodeService {
    /// Wait for qualified background work and retain the existing activity admission lock.
    /// Dispatch authority never changes a manually stopped Worker's intent.
    pub async fn acquire_managed_dispatch(
        &self,
        owner: &str,
        node_id: &str,
    ) -> TalosResult<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
        if node_id == "embedded" {
            return Ok(None);
        }
        if self.store.managed_worker_by_node(node_id).await?.is_none() {
            return Ok(None);
        }
        let generation = self
            .wait_managed_worker(
                ManagedCaller::Dispatch(owner),
                node_id,
                Duration::from_secs(self.managed_runtime()?.policy.start_timeout_seconds.into()),
            )
            .await?;
        let admission = self.admission.for_node(node_id).read_owned().await;
        let current = self
            .store
            .managed_worker_by_node(node_id)
            .await?
            .ok_or_else(not_found)?;
        ManagedCaller::Dispatch(owner).authorize(self.managed_runtime()?)?;
        ensure_owner(&current, owner)?;
        if current.generation != generation
            || current.desired != Desired::Running
            || !self.managed_node_is_available(node_id).await?
        {
            return Err(unavailable());
        }
        self.store
            .record_managed_worker_activity(node_id, now())
            .await?;
        Ok(Some(admission))
    }

    /// Retain admission for background work only while the Worker is already running.
    /// Background polling never changes the Worker's lifecycle intent.
    pub async fn acquire_running_managed_dispatch(
        &self,
        owner: &str,
        node_id: &str,
    ) -> TalosResult<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
        if node_id == "embedded" {
            return Ok(None);
        }
        if self.store.managed_worker_by_node(node_id).await?.is_none() {
            return Ok(None);
        }
        self.acquire_running(ManagedCaller::Dispatch(owner), node_id, false)
            .await
    }

    pub async fn acquire_running_managed_worker(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
        if node_id == "embedded" || self.store.managed_worker_by_node(node_id).await?.is_none() {
            return Ok(None);
        }
        self.acquire_running(ManagedCaller::Request(actor), node_id, false)
            .await
    }

    async fn acquire_running(
        &self,
        caller: ManagedCaller<'_>,
        node_id: &str,
        retry: bool,
    ) -> TalosResult<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
        let admission = self.admission.for_node(node_id).read_owned().await;
        let current = self
            .store
            .managed_worker_by_node(node_id)
            .await?
            .ok_or_else(not_found)?;
        caller.authorize(self.managed_runtime()?)?;
        ensure_owner(&current, caller.owner())?;
        if retry && current.desired == Desired::IdleSleep {
            return Err(TalosError::new(
                ErrorCode::RetrySourceMismatch,
                "Open the Session to verify the original failed message before retrying.",
            ));
        }
        if current.desired != Desired::Running
            || current.step != Step::Stable
            || !self.managed_node_is_available(node_id).await?
        {
            return Err(unavailable());
        }
        Ok(Some(admission))
    }

    pub async fn managed_conversation_node(
        &self,
        actor: &Actor,
        request: crate::ManagedConversationBinding<'_>,
    ) -> TalosResult<Option<String>> {
        let Some(record) = self
            .store
            .managed_worker_by_conversation(request.session_id)
            .await?
        else {
            return Ok(None);
        };
        ensure_managed_worker_access(actor)?;
        if record.owner_user_id != actor.user_id {
            return Err(not_found());
        }
        if request.project_id.is_some()
            || request.node_id.is_some_and(|node| node != record.node_id)
        {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "The Talo conversation belongs to its Talo and cannot use a Project.",
            ));
        }
        Ok(Some(record.node_id))
    }

    pub async fn ensure_managed_node_access(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<()> {
        if node_id != "embedded"
            && !actor.can_use_managed_worker()
            && self.is_managed_worker_node(node_id).await?
        {
            return Err(managed_worker_access_denied());
        }
        Ok(())
    }

    pub async fn authorize_session_dispatch(
        &self,
        owner: &str,
        node_id: &str,
    ) -> TalosResult<talos_types::SessionKind> {
        if node_id != "embedded" && self.is_managed_worker_node(node_id).await? {
            ManagedCaller::Dispatch(owner).authorize(self.managed_runtime()?)?;
            return Ok(talos_types::SessionKind::Talo);
        }
        Ok(talos_types::SessionKind::Standard)
    }
}

pub use talos_auth::ensure_managed_worker_access;

fn managed_worker_access_denied() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Talo requires a Cloud administrator or a Max account.",
    )
}

impl AgentNodeService {
    /// Active requests can wait for shared Wake without owning the Docker operation.
    pub async fn acquire_managed_worker(
        &self,
        actor: &Actor,
        node_id: &str,
    ) -> TalosResult<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
        if node_id == "embedded" {
            return Ok(None);
        }
        let Some(record) = self.store.managed_worker_by_node(node_id).await? else {
            return Ok(None);
        };
        ensure_managed_worker_access(actor)?;
        ensure_owner(&record, &actor.user_id)?;
        let generation = self
            .wait_managed_worker(
                ManagedCaller::Request(actor),
                node_id,
                Duration::from_secs(self.managed_runtime()?.policy.request_wait_seconds.into()),
            )
            .await?;
        let admission = self.admission.for_node(node_id).read_owned().await;
        let current = self
            .store
            .managed_worker_by_node(node_id)
            .await?
            .ok_or_else(not_found)?;
        ensure_owner(&current, &actor.user_id)?;
        if current.generation != generation
            || current.desired != Desired::Running
            || !self.managed_node_is_available(node_id).await?
        {
            return Err(unavailable());
        }
        self.store
            .record_managed_worker_activity(node_id, now())
            .await?;
        Ok(Some(admission))
    }
}

impl AgentNodeService {
    #[cfg(test)]
    pub(super) fn expire_retry_wake_grant(&self, node: &str, session: &str) {
        if let Some(grant) = self
            .retry_grants
            .lock()
            .unwrap()
            .get_mut(&(node.into(), session.into()))
        {
            grant.expires_at = now() - 1;
        }
    }

    async fn retry_key(&self, node: &str) -> TalosResult<ring::hmac::Key> {
        let key = self
            .store
            .get(node)
            .await?
            .and_then(|n| n.credential_hash)
            .ok_or_else(unavailable)?;
        Ok(ring::hmac::Key::new(ring::hmac::HMAC_SHA256, &key))
    }

    /// Capture wake authority before checking the Worker's current failed Turn.
    /// A later confirmed Session mutation invalidates even an in-flight issuer.
    pub fn begin_retry_wake_grant(&self, node: &str, session: &str) -> String {
        let mut grants = self.retry_grants.lock().expect("retry wake lock poisoned");
        let key = (node.into(), session.into());
        grants.retain(|_, grant| grant.expires_at > now());
        let grant = grants.entry(key).or_insert_with(|| RetryWakeAuthorization {
            pending_nonce: None,
            restricted_to: None,
            nonce: uuid::Uuid::new_v4().to_string(),
            expires_at: now() + 300,
        });
        // A history scan is speculative. Keep a narrowed replay token usable
        // until the Worker confirms a newer idle failure.
        if grant.restricted_to.is_some() {
            return grant
                .pending_nonce
                .get_or_insert_with(|| uuid::Uuid::new_v4().to_string())
                .clone();
        }
        grant.nonce.clone()
    }

    /// Activity ends general Retry authority. A grant already narrowed to one
    /// request can only reconnect that request to the Worker until expiry.
    pub fn end_retry_wake_window(&self, node: &str, session: &str) {
        let mut grants = self.retry_grants.lock().expect("retry wake lock poisoned");
        let key = (node.into(), session.into());
        if let Some(grant) = grants.get_mut(&key) {
            grant.pending_nonce = None;
            if grant.restricted_to.is_none() {
                grants.remove(&key);
            }
        }
    }

    /// Revoke wake permission only; this records no execution or history state.
    pub fn invalidate_retry_wake_tokens(&self, node: &str, session: &str) {
        self.retry_grants
            .lock()
            .expect("retry wake lock poisoned")
            .remove(&(node.into(), session.into()));
    }

    fn confirm_retry_wake_grant(&self, node: &str, session: &str, nonce: &str) -> Option<i64> {
        let mut grants = self.retry_grants.lock().expect("retry wake lock poisoned");
        let grant = grants.get_mut(&(node.into(), session.into()))?;
        if grant.expires_at <= now() {
            return None;
        }
        if grant.pending_nonce.as_deref() == Some(nonce) {
            grant.nonce = grant.pending_nonce.take()?;
            grant.restricted_to = None;
            grant.expires_at = now() + 300;
        }
        (grant.nonce == nonce && grant.restricted_to.is_none()).then_some(grant.expires_at)
    }

    /// The caller has just verified the latest idle failed Turn on its Worker.
    pub async fn retry_wake_token(
        &self,
        node: &str,
        session: &str,
        message: &str,
        nonce: &str,
    ) -> TalosResult<Option<String>> {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        let key = self.retry_key(node).await?;
        let Some(expires_at) = self.confirm_retry_wake_grant(node, session, nonce) else {
            return Ok(None);
        };
        let tag = ring::hmac::sign(
            &key,
            &retry_scope(node, session, message, nonce, expires_at),
        );
        Ok(Some(format!(
            "{nonce}.{expires_at}.{}",
            URL_SAFE_NO_PAD.encode(tag.as_ref())
        )))
    }

    pub(super) fn restrict_retry_grant(
        &self,
        node: &str,
        session: &str,
        nonce: &str,
        expiry: i64,
        request: (&str, &str),
    ) -> bool {
        let mut grants = self.retry_grants.lock().expect("retry wake lock poisoned");
        let Some(grant) = grants.get_mut(&(node.into(), session.into())) else {
            return false;
        };
        if grant.nonce != nonce || grant.expires_at != expiry || expiry <= now() {
            return false;
        }
        let scope = hash_token(&format!("{}:{}", request.0, request.1));
        *grant.restricted_to.get_or_insert(scope) == scope
    }

    pub async fn acquire_retry_worker(
        &self,
        actor: &Actor,
        node: &str,
        session: &str,
        message: &str,
        token: Option<&str>,
        request: (&str, &str),
    ) -> TalosResult<Option<tokio::sync::OwnedRwLockReadGuard<()>>> {
        use base64::{engine::general_purpose::URL_SAFE_NO_PAD, Engine};
        ensure_managed_worker_access(actor)?;
        if let Some(token) = token.filter(|token| token.len() <= 128) {
            let key = self.retry_key(node).await?;
            let mut parts = token.split('.');
            if let (Some(nonce), Some(expiry), Some(tag), None) =
                (parts.next(), parts.next(), parts.next(), parts.next())
            {
                let expiry = expiry.parse::<i64>().unwrap_or_default();
                let tag = URL_SAFE_NO_PAD.decode(tag).unwrap_or_default();
                let scope = retry_scope(node, session, message, nonce, expiry);
                if ring::hmac::verify(&key, &scope, &tag).is_ok()
                    && self.restrict_retry_grant(node, session, nonce, expiry, request)
                {
                    return self.acquire_managed_worker(actor, node).await;
                }
            }
        }
        self.acquire_running(ManagedCaller::Request(actor), node, true)
            .await
    }
}

fn retry_scope(node: &str, session: &str, message: &str, nonce: &str, expires_at: i64) -> Vec<u8> {
    serde_json::to_vec(&("talos.retry.v3", node, session, message, nonce, expires_at))
        .expect("string tuple")
}
