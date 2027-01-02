//! Independent provider catalog and account reads. Never borrow a live Session's writer.
use std::sync::{Arc, LazyLock, Mutex as SyncMutex, Weak};
use std::time::{Duration, Instant};

use moka::sync::Cache;
use talos_agent::AgentResult;
use talos_error::TalosError;
use talos_run_control::RunTaskCompletion;
use talos_types::{AgentProviderAccountStatusResponse, AgentProviderKind, ModelListResponse};
use tokio::sync::Mutex;

use crate::{configuration, connection, snapshot, AcpInspectContext, AcpProvider};

type Scope = [u8; 32];
type Workspace = talos_config::EffectiveWorkspace;

const CAPACITY: u64 = 128;
const MODEL_MEMORY_TTL: Duration = Duration::from_secs(300);
const RETRY_DELAY: Duration = Duration::from_secs(30);

/// Only overlapping requests share a completion. A Moka eviction must not
/// release a running probe or create a second writer for the same scope.
type Flight<T> = Mutex<Option<Completion<T>>>;
struct Flights<T>(SyncMutex<std::collections::HashMap<Scope, Weak<Flight<T>>>>);

impl<T> Default for Flights<T> {
    fn default() -> Self {
        Self(SyncMutex::default())
    }
}

impl<T> Flights<T> {
    fn for_scope(&self, scope: Scope) -> Arc<Flight<T>> {
        let mut active = self.0.lock().unwrap();
        if let Some(flight) = active.get(&scope).and_then(Weak::upgrade) {
            return flight;
        }
        active.retain(|_, entry| entry.strong_count() != 0);
        let flight = Arc::new(Mutex::new(None));
        active.insert(scope, Arc::downgrade(&flight));
        flight
    }
}

struct Completion<T> {
    at: Instant,
    forced: bool,
    result: AgentResult<T>,
}

impl<T> Completion<T> {
    fn covers(&self, requested: Instant, refresh: bool) -> bool {
        self.at > requested && (!refresh || self.forced)
    }
}

struct ConfiguredExpiry;

impl<T> moka::Expiry<Scope, (Duration, T)> for ConfiguredExpiry {
    fn expire_after_create(
        &self,
        _: &Scope,
        value: &(Duration, T),
        _: Instant,
    ) -> Option<Duration> {
        Some(value.0)
    }

    fn expire_after_update(
        &self,
        _: &Scope,
        value: &(Duration, T),
        _: Instant,
        _: Option<Duration>,
    ) -> Option<Duration> {
        Some(value.0)
    }
}

/// Native option probes borrow a live handle, so only the caller can run them.
pub(crate) struct Observation<T> {
    values: Cache<Scope, (Duration, T)>,
    flights: Flights<T>,
}

impl<T: Clone + Send + Sync + 'static> Default for Observation<T> {
    fn default() -> Self {
        Self {
            values: Cache::builder()
                .max_capacity(CAPACITY)
                .expire_after(ConfiguredExpiry)
                .build(),
            flights: Flights::default(),
        }
    }
}

impl<T: Clone + Send + Sync + 'static> Observation<T> {
    pub(crate) async fn read(
        &self,
        scope: Scope,
        ttl: Duration,
        refresh: bool,
        load: impl std::future::Future<Output = AgentResult<T>>,
    ) -> AgentResult<T> {
        let requested = Instant::now();
        let flight = self.flights.for_scope(scope);
        let mut slot = flight.lock().await;
        if let Some(done) = slot.as_ref().filter(|done| done.covers(requested, refresh)) {
            return done.result.clone();
        }
        if let Some((previous, value)) = self.values.get(&scope) {
            if ttl != previous {
                self.values.invalidate(&scope);
            } else if !refresh {
                return Ok(value);
            }
        }
        let result = load.await;
        if let Ok(value) = &result {
            if !ttl.is_zero() {
                self.values.insert(scope, (ttl, value.clone()));
            }
        }
        *slot = Some(Completion {
            at: Instant::now(),
            forced: refresh,
            result: result.clone(),
        });
        result
    }
}

#[derive(Clone, Copy, PartialEq)]
enum ReadMode {
    Display,
    // Internal consumers need current routes and must hold their discovery slot.
    Current,
    Force,
}

impl ReadMode {
    fn request(refresh: bool) -> Self {
        if refresh {
            Self::Force
        } else {
            Self::Display
        }
    }
}

/// Probe ownership is independent of value eviction. Both account and model
/// refreshes run under the provider's cancellation and shutdown barriers.
struct Refreshes<T> {
    flights: Flights<Arc<T>>,
    backoff: Cache<Scope, ()>,
}

impl<T> Default for Refreshes<T> {
    fn default() -> Self {
        Self {
            flights: Flights::default(),
            backoff: Cache::builder()
                .max_capacity(CAPACITY)
                .time_to_live(RETRY_DELAY)
                .build(),
        }
    }
}

impl<T: Send + Sync + 'static> Refreshes<T> {
    async fn read<F>(
        &self,
        provider: &AcpProvider,
        scope: Scope,
        mode: ReadMode,
        cached: impl FnOnce() -> Option<(Arc<T>, bool)>,
        load: impl FnOnce(bool) -> F,
    ) -> AgentResult<Arc<T>>
    where
        F: std::future::Future<Output = AgentResult<Arc<T>>> + Send + 'static,
    {
        let requested = Instant::now();
        let flight = self.flights.for_scope(scope);
        let mut refresh = mode == ReadMode::Force;
        if let Some((value, fresh)) = cached().filter(|_| !refresh) {
            if fresh {
                return Ok(value);
            }
            if mode == ReadMode::Display {
                if !self.backoff.contains_key(&scope) {
                    if let Ok(probe) = flight.try_lock_owned() {
                        if probe.as_ref().is_none_or(|done| done.at <= requested) {
                            self.schedule(provider, scope, probe, load(true)).await;
                        }
                    }
                }
                return Ok(value);
            }
            refresh = true;
        }
        let mut probe = flight.lock().await;
        if let Some(done) = probe
            .as_ref()
            .filter(|done| done.covers(requested, refresh))
        {
            return done.result.clone();
        }
        Self::finish(
            &self.backoff,
            scope,
            &mut probe,
            refresh,
            load(refresh).await,
        )
    }

    async fn schedule(
        &self,
        provider: &AcpProvider,
        scope: Scope,
        mut probe: tokio::sync::OwnedMutexGuard<Option<Completion<Arc<T>>>>,
        load: impl std::future::Future<Output = AgentResult<Arc<T>>> + Send + 'static,
    ) {
        let (tasks, mut shutdown) = {
            let started = provider.inner.started.lock().await;
            let Some(provider) = started.as_ref() else {
                return;
            };
            (provider.control.tasks(), provider.shutdown.subscribe())
        };
        let backoff = self.backoff.clone();
        if let Err(error) = tasks.spawn(move |cancel| async move {
            tokio::select! {
                biased;
                _ = cancel.requested() => {}
                _ = shutdown.changed() => {}
                result = load => {
                    if let Err(error) = Self::finish(&backoff, scope, &mut probe, true, result) {
                        talos_logging::report_error(&error);
                    }
                }
            }
            RunTaskCompletion::Confirmed(())
        }) {
            self.backoff.insert(scope, ());
            let failure = TalosError::internal("Cannot schedule ACP discovery refresh")
                .context(format!("{error:?}"));
            talos_logging::report_error(&failure);
        }
    }

    fn finish(
        backoff: &Cache<Scope, ()>,
        scope: Scope,
        probe: &mut Option<Completion<Arc<T>>>,
        forced: bool,
        result: AgentResult<Arc<T>>,
    ) -> AgentResult<Arc<T>> {
        if result.is_ok() {
            backoff.invalidate(&scope);
        } else {
            backoff.insert(scope, ());
        }
        *probe = Some(Completion {
            at: Instant::now(),
            forced,
            result: result.clone(),
        });
        result
    }
}

pub(super) struct Catalogs {
    values: Cache<Scope, Arc<ModelListResponse>>,
    refreshes: Refreshes<ModelListResponse>,
}

impl Default for Catalogs {
    fn default() -> Self {
        Self {
            values: Cache::builder()
                .max_capacity(CAPACITY)
                .time_to_live(MODEL_MEMORY_TTL)
                .build(),
            refreshes: Refreshes::default(),
        }
    }
}

type Accounts = AgentProviderAccountStatusResponse;
static ACCOUNT_REFRESHES: LazyLock<Refreshes<Accounts>> = LazyLock::new(Refreshes::default);
static FRESH_ACCOUNTS: LazyLock<Cache<Scope, (Duration, Arc<Accounts>)>> = LazyLock::new(|| {
    Cache::builder()
        .max_capacity(CAPACITY)
        .expire_after(ConfiguredExpiry)
        .build()
});
static LAST_ACCOUNTS: LazyLock<Cache<Scope, Arc<Accounts>>> =
    LazyLock::new(|| Cache::new(CAPACITY));

fn forget_accounts(scope: Scope) {
    FRESH_ACCOUNTS.invalidate(&scope);
    LAST_ACCOUNTS.invalidate(&scope);
}

pub(super) async fn finish_probe<T>(
    probe: Option<connection::Connection>,
    drains: &Arc<tokio::sync::Semaphore>,
    result: AgentResult<T>,
) -> AgentResult<T> {
    if let Some(probe) = probe {
        let permit = drains.clone().try_acquire_owned().ok();
        if let Err(error) = probe.detach_shutdown(permit).await {
            talos_logging::report_error(&error);
        }
    }
    result
}

impl AcpProvider {
    pub(super) fn cached_catalog(&self, scope: Scope) -> Option<Arc<ModelListResponse>> {
        let inner = &self.inner;
        inner.catalogs.values.optionally_get_with(scope, || {
            snapshot::load(&inner.state_root, &inner.provider_id, scope).map(Arc::new)
        })
    }

    fn has_cli_only_account(&self, scope: Scope, ttl_secs: u64) -> bool {
        let Some(catalog) = self.cached_catalog(scope) else {
            return false;
        };
        let ttl = Duration::from_secs(ttl_secs);
        snapshot::now_millis().is_some_and(|now| snapshot::is_fresh(&catalog, now, ttl))
            && catalog
                .agent_capabilities
                .is_some_and(|caps| !caps.account_status)
    }

    fn scope(&self, workspace: &Workspace) -> AgentResult<Scope> {
        configuration::scope_hash(&self.inner, workspace)
            .ok_or_else(|| TalosError::internal("Invalid ACP discovery scope"))
    }

    pub(super) async fn provider_catalog(
        &self,
        workspace: &Workspace,
        refresh: bool,
    ) -> AgentResult<ModelListResponse> {
        self.catalog_with_mode(workspace, ReadMode::request(refresh))
            .await
    }

    pub(super) async fn current_catalog(
        &self,
        workspace: &Workspace,
    ) -> AgentResult<ModelListResponse> {
        self.catalog_with_mode(workspace, ReadMode::Current).await
    }

    async fn catalog_with_mode(
        &self,
        workspace: &Workspace,
        mode: ReadMode,
    ) -> AgentResult<ModelListResponse> {
        let scope = self.scope(workspace)?;
        let ttl = Duration::from_secs(self.policy().model_catalog_ttl_secs);
        let cached = || {
            if ttl.is_zero() {
                return None;
            }
            let catalog = self.cached_catalog(scope)?;
            // A partial refresh may not observe every model before the deadline.
            configuration::hydrate_from_catalog(scope, &catalog.models);
            let now = snapshot::now_millis()?;
            let at = catalog.refreshed_at?;
            let fresh = snapshot::is_fresh(&catalog, now, ttl);
            (fresh || (at >= 0 && at <= now && !catalog.models.is_empty()))
                .then_some((catalog, fresh))
        };
        let load = |forced| {
            let provider = self.clone();
            let workspace = workspace.clone();
            async move {
                let catalog = Arc::new(provider.probe_catalog(&workspace, scope, forced).await?);
                if !ttl.is_zero() && provider.policy().model_catalog_ttl_secs != 0 {
                    let inner = &provider.inner;
                    snapshot::save(&inner.state_root, &inner.provider_id, scope, &catalog);
                    inner.catalogs.values.insert(scope, catalog.clone());
                }
                Ok(catalog)
            }
        };
        let mut result = (*self
            .inner
            .catalogs
            .refreshes
            .read(self, scope, mode, cached, load)
            .await?)
            .clone();
        configuration::apply_cached_thoughts(scope, &mut result.models);
        Ok(result)
    }

    async fn probe_catalog(
        &self,
        workspace: &Workspace,
        scope: Scope,
        refresh: bool,
    ) -> AgentResult<ModelListResponse> {
        let probe = self.inner.connect(self.concurrent_prompts, None).await?;
        let handle = probe.handle().ok_or_else(connection::disconnected)?;
        let result = self
            .read_catalog(handle, workspace, Some(scope), None, refresh)
            .await;
        finish_probe(Some(probe), &self.inner.probe_drains, result).await
    }

    pub(super) async fn read_accounts(
        &self,
        workspace: &Workspace,
        kind: AgentProviderKind,
        refresh: bool,
    ) -> AgentResult<AgentProviderAccountStatusResponse> {
        let scope = self.scope(workspace)?;
        let ttl = Duration::from_secs(self.policy().account_status_ttl_secs);
        let cached = || {
            if ttl.is_zero() {
                forget_accounts(scope);
                return None;
            }
            if let Some((previous, value)) = FRESH_ACCOUNTS.get(&scope) {
                return Some((value, ttl == previous));
            }
            LAST_ACCOUNTS.get(&scope).map(|value| (value, false))
        };
        let load = |forced| {
            let provider = self.clone();
            let workspace = workspace.clone();
            async move {
                let result = provider
                    .probe_accounts(&workspace, kind, scope, forced)
                    .await;
                let value = match result {
                    Ok(value) => Arc::new(value),
                    Err(error) => {
                        if error.is_code(talos_error::ErrorCode::Unauthenticated)
                            || error.is_code(talos_error::ErrorCode::PermissionDenied)
                        {
                            forget_accounts(scope);
                        }
                        return Err(error);
                    }
                };
                if !ttl.is_zero() && provider.policy().account_status_ttl_secs != 0 {
                    LAST_ACCOUNTS.insert(scope, value.clone());
                    FRESH_ACCOUNTS.insert(scope, (ttl, value.clone()));
                } else {
                    forget_accounts(scope);
                }
                Ok(value)
            }
        };
        ACCOUNT_REFRESHES
            .read(self, scope, ReadMode::request(refresh), cached, load)
            .await
            .map(|response| (*response).clone())
    }

    async fn probe_accounts(
        &self,
        workspace: &Workspace,
        kind: AgentProviderKind,
        scope: Scope,
        refresh: bool,
    ) -> AgentResult<Accounts> {
        talos_fs::create_directory(&workspace.root, true)?;
        // Pi's CLI needs the set of routes, but no ACP transport. For
        // Antigravity a negotiated CLI-only profile can skip ACP startup.
        let options = if kind == AgentProviderKind::Pi {
            self.current_catalog(workspace).await?.agent_options
        } else {
            Vec::new()
        };
        let cli_only = kind == AgentProviderKind::Pi
            || (kind == AgentProviderKind::Antigravity
                && self.has_cli_only_account(scope, self.policy().model_catalog_ttl_secs));
        let probe = if cli_only {
            None
        } else {
            Some(self.inner.connect(self.concurrent_prompts, None).await?)
        };
        let result = {
            let handle = probe
                .as_ref()
                .map(|p| p.handle().ok_or_else(connection::disconnected))
                .transpose()?;
            let ctx = AcpInspectContext::new(
                &self.inner,
                &workspace.root,
                &options,
                refresh,
                handle.as_ref(),
                self.inspector.as_ref(),
            );
            self.inspector.catalog_accounts(&ctx).await
        };
        let mut accounts = finish_probe(probe, &self.inner.probe_drains, result).await?;
        for account in &mut accounts {
            if account.status.authentication
                == Some(talos_types::AgentAuthenticationState::Unauthenticated)
            {
                account.status.quota = None;
            }
        }
        let refreshed_at = snapshot::now_millis()
            .ok_or_else(|| TalosError::internal("Invalid account observation time"))?
            / 1000;
        Ok(AgentProviderAccountStatusResponse {
            accounts,
            refreshed_at,
        })
    }
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
