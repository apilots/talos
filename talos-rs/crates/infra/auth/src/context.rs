//! Auth-domain verified contexts. Local readers never initialize or refresh them.
use std::{
    collections::HashMap,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};

use sha2::{Digest, Sha256};
use talos_cloud_sdk::{talos_cloud_types::IntrospectionRequestDto, TalosCloudClient};
use talos_error::{ErrorCode, TalosError, TalosResult};
use tokio::{sync::watch, task::JoinHandle, time::Instant};

use crate::{CloudSessionCache, RequestIdentity};

const REFRESH: Duration = Duration::from_secs(60);
const VALIDITY: Duration = Duration::from_secs(120);
const REQUEST_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_CONTEXTS: usize = 256;

type Fingerprint = [u8; 32];
type Sessions = Arc<Mutex<HashMap<Fingerprint, Arc<Context>>>>;

pub(crate) struct AuthContexts {
    ttl: Option<Duration>,
    sessions: Box<[Sessions]>,
    admissions: tokio::sync::Semaphore,
    refreshes: Arc<tokio::sync::Semaphore>,
    closed: AtomicBool,
    tasks: tokio_util::task::TaskTracker,
}

struct Context {
    admission: tokio::sync::Mutex<()>,
    initialized: AtomicBool,
    cancelled: AtomicBool,
    last_used: Mutex<Instant>,
    state: watch::Sender<TalosResult<VerifiedContext>>,
    task: Mutex<Option<JoinHandle<()>>>,
}

/// Current validity snapshot of a retained [`AccessTokenLease`].
/// Never exposes the underlying bearer token.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessTokenValidity {
    pub user_id: String,
    pub role: crate::UserRole,
    pub user_type: crate::UserType,
    pub auth_disabled: bool,
    pub expires_at_ms: Option<i64>,
    pub remaining_validity: Duration,
}

/// Keeps an admitted credential's maintenance alive while a connection owns it.
/// Services without cached authorization maintenance use the default lease.
#[derive(Clone, Default)]
pub struct AccessTokenLease {
    context: Option<Arc<Context>>,
}

impl std::fmt::Debug for AccessTokenLease {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("AccessTokenLease")
            .field("live", &self.context.is_some())
            .finish()
    }
}

impl AccessTokenLease {
    /// Returns true when backed by a live managed authentication context.
    pub fn is_live(&self) -> bool {
        self.context.is_some()
    }

    /// Recheck the retained authentication context without exposing the bearer token.
    pub fn validity(&self) -> TalosResult<AccessTokenValidity> {
        let Some(context) = &self.context else {
            return Err(unauthenticated());
        };
        context.validity()
    }
}

#[derive(Clone)]
struct VerifiedContext {
    identity: RequestIdentity,
    verified_at: Instant,
    validity: Duration,
    expires_at_ms: Option<i64>,
}

impl VerifiedContext {
    fn remaining_validity(&self) -> TalosResult<Duration> {
        let now_ms = CloudSessionCache::now_ms();
        if self.expires_at_ms.is_some_and(|expiry| expiry <= now_ms) {
            return Err(unauthenticated());
        }
        let elapsed = self.verified_at.elapsed();
        if elapsed >= self.validity {
            return Err(TalosError::new(
                ErrorCode::ServiceUnavailable,
                "Authentication verification is temporarily unavailable.",
            ));
        }
        let remaining = self.validity - elapsed;
        Ok(match self.expires_at_ms {
            Some(expiry_ms) => {
                let token_remaining = Duration::from_millis(
                    u64::try_from(expiry_ms.saturating_sub(now_ms)).unwrap_or(0),
                );
                remaining.min(token_remaining)
            }
            None => remaining,
        })
    }

    fn validate(&self) -> TalosResult<()> {
        self.remaining_validity().map(|_| ())
    }

    fn identity(&self) -> TalosResult<RequestIdentity> {
        self.validate()?;
        Ok(self.identity.clone())
    }

    fn validity_snapshot(&self) -> TalosResult<AccessTokenValidity> {
        let remaining_validity = self.remaining_validity()?;
        Ok(AccessTokenValidity {
            user_id: self.identity.user_id.clone(),
            role: self.identity.role,
            user_type: self.identity.user_type,
            auth_disabled: self.identity.auth_disabled,
            expires_at_ms: self.expires_at_ms,
            remaining_validity,
        })
    }
}

impl Context {
    fn stop(&self, error: TalosError) {
        self.initialized.store(true, Ordering::SeqCst);
        let _ = self.state.send_replace(Err(error));
        if let Some(task) = self.task.lock().expect("Auth task lock").take() {
            task.abort();
        }
    }

    fn identity(&self) -> TalosResult<RequestIdentity> {
        self.state
            .borrow()
            .as_ref()
            .map_err(Clone::clone)?
            .identity()
    }

    fn validity(&self) -> TalosResult<AccessTokenValidity> {
        self.state
            .borrow()
            .as_ref()
            .map_err(Clone::clone)?
            .validity_snapshot()
    }
}

impl Drop for Context {
    fn drop(&mut self) {
        if let Some(task) = self.task.get_mut().expect("Auth task lock").take() {
            task.abort();
        }
    }
}

impl Default for AuthContexts {
    fn default() -> Self {
        Self::new(1, None)
    }
}

impl AuthContexts {
    fn new(shards: usize, ttl: Option<Duration>) -> Self {
        Self {
            ttl,
            sessions: (0..shards).map(|_| Sessions::default()).collect(),
            admissions: tokio::sync::Semaphore::new(MAX_CONTEXTS),
            refreshes: Arc::new(tokio::sync::Semaphore::new(MAX_CONTEXTS)),
            closed: AtomicBool::new(false),
            tasks: Default::default(),
        }
    }

    pub(crate) fn with_ttl(seconds: u64) -> Self {
        Self::new(1, Some(Duration::from_secs(seconds.max(1)).min(VALIDITY)))
    }

    pub(crate) fn sharded(seconds: u64) -> Self {
        // Keep individual sweeps and the number of concurrent issuer requests
        // bounded even when a shared service hosts many distinct owners.
        Self::new(128, Some(Duration::from_secs(seconds.max(1)).min(VALIDITY)))
    }

    fn shard(&self, key: &Fingerprint) -> &Sessions {
        &self.sessions[usize::from(key[0]) % self.sessions.len()]
    }

    pub(crate) async fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        self.tasks.close();
        for shard in &self.sessions {
            for (_, context) in shard.lock().expect("Auth contexts lock").drain() {
                context.stop(unauthenticated());
            }
        }
        self.tasks.wait().await;
    }

    pub(crate) fn identity(&self, token: &str) -> TalosResult<RequestIdentity> {
        let key = fingerprint(token);
        let sessions = self.shard(&key).lock().expect("Auth contexts lock");
        let context = sessions.get(&key).ok_or_else(unauthenticated)?;
        let identity = context.identity()?;
        *context.last_used.lock().expect("Auth usage lock") = Instant::now();
        Ok(identity)
    }

    pub(crate) fn retain(&self, token: &str) -> TalosResult<AccessTokenLease> {
        let key = fingerprint(token);
        let sessions = self.shard(&key).lock().expect("Auth contexts lock");
        let context = sessions.get(&key).ok_or_else(unauthenticated)?;
        context.identity()?;
        Ok(AccessTokenLease {
            context: Some(context.clone()),
        })
    }

    pub(crate) fn invalidate(&self, token: &str) {
        let key = fingerprint(token);
        if let Some(context) = self
            .shard(&key)
            .lock()
            .expect("Auth contexts lock")
            .remove(&key)
        {
            context.stop(unauthenticated());
        }
    }

    pub(crate) async fn verify(
        &self,
        client: &TalosCloudClient,
        token: &str,
    ) -> TalosResult<RequestIdentity> {
        let validity = self.ttl.unwrap_or(VALIDITY);
        let key = fingerprint(token);
        loop {
            let context = {
                let mut sessions = self.shard(&key).lock().expect("Auth contexts lock");
                if self.closed.load(Ordering::SeqCst) {
                    return Err(unauthenticated());
                }
                if let Some(context) = sessions.get(&key) {
                    if context.initialized.load(Ordering::SeqCst) {
                        match context.identity() {
                            Ok(identity) => {
                                *context.last_used.lock().expect("Auth usage lock") =
                                    Instant::now();
                                return Ok(identity);
                            }
                            Err(error) if error.is_code(ErrorCode::ServiceUnavailable) => {
                                return Err(error)
                            }
                            Err(_) => {} // Drop rejected or expired proofs before readmission.
                        }
                    }
                }
                sessions.retain(|_, context| {
                    if !context.initialized.load(Ordering::SeqCst) {
                        return true;
                    }
                    let validity = context
                        .state
                        .borrow()
                        .as_ref()
                        .map_err(Clone::clone)
                        .and_then(VerifiedContext::validate);
                    if let Err(error) = validity {
                        // Keep known outage proofs for their existing refresh owner.
                        // Local readers still reject them at the original deadline.
                        if error.is_code(ErrorCode::ServiceUnavailable) {
                            return true;
                        }
                        context.stop(error);
                        return false;
                    }
                    true
                });
                if let Some(context) = sessions.get(&key) {
                    context.clone()
                } else {
                    if sessions.len() >= MAX_CONTEXTS {
                        // In-flight admissions and retained connections have another Arc.
                        // Recent local users keep their proof even without a connection lease.
                        let oldest = sessions
                            .iter()
                            .filter(|(_, context)| {
                                context.initialized.load(Ordering::SeqCst)
                                    && Arc::strong_count(context) == 1
                            })
                            .map(|(key, context)| {
                                (*key, *context.last_used.lock().expect("Auth usage lock"))
                            })
                            .filter(|(_, last_used)| last_used.elapsed() >= validity)
                            .min_by_key(|(_, last_used)| *last_used);
                        if let Some(context) = oldest.and_then(|(key, _)| sessions.remove(&key)) {
                            context.stop(unauthenticated());
                        }
                    }
                    if sessions.len() >= MAX_CONTEXTS {
                        return Err(TalosError::new(
                            ErrorCode::ServiceUnavailable,
                            "Authentication context capacity reached.",
                        ));
                    }
                    let (state, _) = watch::channel(Err(unauthenticated()));
                    let context = Arc::new(Context {
                        admission: Default::default(),
                        initialized: AtomicBool::new(false),
                        cancelled: AtomicBool::new(false),
                        last_used: Mutex::new(Instant::now()),
                        state,
                        task: Mutex::new(None),
                    });
                    sessions.insert(key, context.clone());
                    context
                }
            };
            // Single flight per credential; unrelated login/reconnect cannot queue
            // behind a held issuer request. Local readers never take this lock.
            let _admission = context.admission.lock().await;
            if context.cancelled.load(Ordering::SeqCst) {
                drop(_admission);
                continue;
            }
            if context.initialized.load(Ordering::SeqCst) {
                let identity = context.identity()?;
                *context.last_used.lock().expect("Auth usage lock") = Instant::now();
                return Ok(identity);
            }
            let mut pending = PendingAdmission {
                contexts: self,
                key,
                context: &context,
                committed: false,
            };
            let _permit = match self.admissions.try_acquire() {
                Ok(permit) => permit,
                Err(_) => {
                    return Err(pending.fail(TalosError::new(
                        ErrorCode::ServiceUnavailable,
                        "Authentication admission capacity reached.",
                    )));
                }
            };
            let verified = verify_remote(client, token, validity).await;
            // Logout removes this generation before awaiting Cloud. A late result cannot publish.
            let mut sessions = self.shard(&key).lock().expect("Auth contexts lock");
            let current = sessions
                .get(&key)
                .is_some_and(|entry| Arc::ptr_eq(entry, &context));
            if !current {
                pending.committed = true;
                return Err(unauthenticated());
            }
            return match verified {
                Ok(verified) => {
                    let identity = match verified.identity() {
                        Ok(identity) => identity,
                        Err(error) => return Err(pending.fail_locked(&mut sessions, error)),
                    };
                    *context.last_used.lock().expect("Auth usage lock") = Instant::now();
                    let _ = context.state.send_replace(Ok(verified));
                    let client = client.clone();
                    let token = token.to_owned();
                    let state = context.state.clone();
                    let period = REFRESH.min(validity / 2);
                    let mut refresh = tokio::time::interval_at(Instant::now() + period, period);
                    refresh.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    let refreshes = self.refreshes.clone();
                    let shard = (self.sessions.len() > 1).then(|| Arc::downgrade(self.shard(&key)));
                    let lifetime = RefreshLifetime;
                    tracing::info!("Cloud authorization refresh started");
                    *context.task.lock().expect("Auth task lock") =
                        Some(self.tasks.spawn(async move {
                            let _lifetime = lifetime;
                            loop {
                                refresh.tick().await;
                                if let Some(shard) = &shard {
                                    let Some(shard) = shard.upgrade() else { return };
                                    let mut entries = shard.lock().expect("Auth contexts lock");
                                    let Some(current) = entries.get(&key) else {
                                        return;
                                    };
                                    if !current.state.same_channel(&state) {
                                        return;
                                    }
                                    if Arc::strong_count(current) == 1
                                        && current
                                            .last_used
                                            .lock()
                                            .expect("Auth usage lock")
                                            .elapsed()
                                            >= validity
                                    {
                                        entries.remove(&key);
                                        return;
                                    }
                                }
                                let Ok(_permit) = refreshes.acquire().await else {
                                    return;
                                };
                                match verify_remote(&client, &token, validity).await {
                                    Ok(verified) => {
                                        let same_account =
                                            state.borrow().as_ref().is_ok_and(|old| {
                                                old.identity.user_id == verified.identity.user_id
                                            });
                                        if !same_account {
                                            let _ = state.send_replace(Err(unauthenticated()));
                                            return;
                                        }
                                        let _ = state.send_replace(Ok(verified));
                                    }
                                    Err(error) => {
                                        let rejected = matches!(
                                            error.error_code(),
                                            ErrorCode::Unauthenticated
                                                | ErrorCode::PermissionDenied
                                        );
                                        talos_logging::report_error(&error);
                                        if rejected {
                                            let _ = state.send_replace(Err(error));
                                            return;
                                        }
                                        refresh.reset_at(
                                            Instant::now() + Duration::from_secs(15).min(period),
                                        );
                                        // Publish attempt completion without extending the proof.
                                        state.send_modify(|_| {});
                                    }
                                }
                            }
                        }));
                    context.initialized.store(true, Ordering::SeqCst);
                    pending.committed = true;
                    Ok(identity)
                }
                Err(error) => Err(pending.fail_locked(&mut sessions, error)),
            };
        }
    }
}

struct PendingAdmission<'a> {
    contexts: &'a AuthContexts,
    key: Fingerprint,
    context: &'a Arc<Context>,
    committed: bool,
}
impl PendingAdmission<'_> {
    fn fail(&mut self, error: TalosError) -> TalosError {
        let mut sessions = self
            .contexts
            .shard(&self.key)
            .lock()
            .expect("Auth contexts lock");
        self.fail_locked(&mut sessions, error)
    }

    fn fail_locked(
        &mut self,
        sessions: &mut HashMap<Fingerprint, Arc<Context>>,
        error: TalosError,
    ) -> TalosError {
        self.committed = true;
        if sessions
            .get(&self.key)
            .is_some_and(|entry| Arc::ptr_eq(entry, self.context))
        {
            sessions.remove(&self.key);
            self.context.stop(error.clone());
            error
        } else {
            unauthenticated()
        }
    }
}
impl Drop for PendingAdmission<'_> {
    fn drop(&mut self) {
        if !self.committed {
            let mut sessions = self
                .contexts
                .shard(&self.key)
                .lock()
                .expect("Auth contexts lock");
            if sessions
                .get(&self.key)
                .is_some_and(|entry| Arc::ptr_eq(entry, self.context))
            {
                sessions.remove(&self.key);
                self.context.cancelled.store(true, Ordering::SeqCst);
                self.context.stop(TalosError::new(
                    ErrorCode::ServiceUnavailable,
                    "Authentication verification was cancelled.",
                ));
            }
        }
    }
}

struct RefreshLifetime;
impl Drop for RefreshLifetime {
    fn drop(&mut self) {
        tracing::info!("Cloud authorization refresh stopped");
    }
}

async fn verify_remote(
    client: &TalosCloudClient,
    token: &str,
    validity: Duration,
) -> TalosResult<VerifiedContext> {
    let response = tokio::time::timeout(
        REQUEST_TIMEOUT,
        client.introspect(IntrospectionRequestDto {
            token: token.to_owned(),
        }),
    )
    .await
    .map_err(|error| {
        TalosError::from_source(
            ErrorCode::ServiceUnavailable,
            "Authentication verification timed out.",
            error,
        )
    })?
    .map_err(super::cloud::map_cloud_error)?;
    let expires_at_ms = response.expires_at_ms;
    let identity = super::cloud::map_identity(response, token)?;
    Ok(VerifiedContext {
        identity,
        verified_at: Instant::now(),
        validity,
        expires_at_ms,
    })
}

fn fingerprint(token: &str) -> Fingerprint {
    Sha256::digest(token.as_bytes()).into()
}
fn unauthenticated() -> TalosError {
    TalosError::new(
        ErrorCode::Unauthenticated,
        "No valid local authentication context.",
    )
}

#[cfg(test)]
#[path = "context_tests.rs"]
mod tests;
