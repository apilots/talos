//! Independent provider catalog and account reads. Never borrow a live Session's writer.
use std::sync::{Arc, LazyLock};
use std::time::{Duration, Instant};

use moka::sync::Cache;
use talos_agent::AgentResult;
use talos_error::TalosError;
use talos_types::{AgentProviderAccountStatusResponse, AgentProviderKind, ModelListResponse};
use tokio::sync::Mutex;

use crate::{configuration, connection, snapshot, AcpInspectContext, AcpProvider};

type Scope = [u8; 32];
type Workspace = talos_config::EffectiveWorkspace;

/// Serialize fills per scope. A concurrent caller can use the result of a fill
/// that finished after it arrived, even for explicit refresh or a zero TTL.
pub(crate) struct Observation<T>(Mutex<Option<(Instant, T)>>);

impl<T> Default for Observation<T> {
    fn default() -> Self {
        Self(Mutex::new(None))
    }
}

impl<T: Clone> Observation<T> {
    pub(crate) async fn read(
        &self,
        ttl: Duration,
        refresh: bool,
        load: impl std::future::Future<Output = AgentResult<T>>,
    ) -> AgentResult<T> {
        let requested = Instant::now();
        let mut slot = self.0.lock().await;
        if let Some((completed, value)) = &*slot {
            if *completed > requested || (!refresh && completed.elapsed() < ttl) {
                return Ok(value.clone());
            }
        }
        let value = load.await?;
        *slot = Some((Instant::now(), value.clone()));
        Ok(value)
    }
}

#[derive(Default)]
struct Discovery {
    models: Observation<ModelListResponse>,
    accounts: Observation<AgentProviderAccountStatusResponse>,
}

fn discovery(scope: Scope) -> Arc<Discovery> {
    static CACHE: LazyLock<Cache<Scope, Arc<Discovery>>> = LazyLock::new(|| Cache::new(128));
    CACHE.get_with(scope, Default::default)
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
    fn has_cli_only_account(&self, scope: Scope, ttl_secs: u64) -> bool {
        let Some(catalog) = snapshot::load(&self.inner.state_root, &self.inner.provider_id, scope)
        else {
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
        let scope = self.scope(workspace)?;
        let ttl = Duration::from_secs(self.policy().model_catalog_ttl_secs);
        let root = &self.inner.state_root;
        let id = &self.inner.provider_id;
        if let Some(mut catalog) = snapshot::load(root, id, scope) {
            // A refresh may only observe a subset of models before the probe deadline.
            configuration::hydrate_from_catalog(scope, &catalog.models);
            if !refresh
                && snapshot::now_millis().is_some_and(|now| snapshot::is_fresh(&catalog, now, ttl))
            {
                configuration::apply_cached_thoughts(scope, &mut catalog.models);
                return Ok(catalog);
            }
        }
        // Only share overlapping requests here. The persisted snapshot owns freshness.
        discovery(scope)
            .models
            .read(Duration::ZERO, refresh, async {
                let probe = self.inner.connect(self.concurrent_prompts, None).await?;
                let handle = probe.handle().ok_or_else(connection::disconnected)?;
                let result = self
                    .read_catalog(handle, workspace, Some(scope), None, refresh)
                    .await;
                let catalog = finish_probe(Some(probe), &self.inner.probe_drains, result).await?;
                if !ttl.is_zero() {
                    snapshot::save(root, id, scope, &catalog);
                }
                Ok(catalog)
            })
            .await
    }

    pub(super) async fn read_accounts(
        &self,
        workspace: &Workspace,
        kind: AgentProviderKind,
        refresh: bool,
    ) -> AgentResult<AgentProviderAccountStatusResponse> {
        let scope = self.scope(workspace)?;
        let policy = self.policy();
        let ttl = Duration::from_secs(policy.account_status_ttl_secs);
        discovery(scope)
            .accounts
            .read(ttl, refresh, async {
                talos_fs::create_directory(&workspace.root, true)?;
                // Pi's CLI needs the set of routes, but no ACP transport. For
                // Antigravity a negotiated CLI-only profile can skip ACP startup.
                let options = if kind == AgentProviderKind::Pi {
                    self.provider_catalog(workspace, false).await?.agent_options
                } else {
                    Vec::new()
                };
                let cli_only = kind == AgentProviderKind::Pi
                    || (kind == AgentProviderKind::Antigravity
                        && self.has_cli_only_account(scope, policy.model_catalog_ttl_secs));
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
                let accounts = finish_probe(probe, &self.inner.probe_drains, result).await?;
                let refreshed_at = snapshot::now_millis()
                    .ok_or_else(|| TalosError::internal("Invalid account observation time"))?
                    / 1000;
                Ok(AgentProviderAccountStatusResponse {
                    accounts,
                    refreshed_at,
                })
            })
            .await
    }
}

#[cfg(test)]
#[path = "catalog_tests.rs"]
mod tests;
