use std::sync::Arc;
use talos_config::{PluginsRuntimeConfig, SkillsRuntimeConfig};
use talos_error::TalosResult;
use talos_plugin::PluginManager;
use talos_skills::SkillRoots;
use talos_types::{
    PluginDisableRequest, PluginDisableResponse, PluginEnableRequest, PluginEnableResponse,
    PluginInstallRequest, PluginInstallResponse, PluginListRequest, PluginListResponse,
    PluginReadRequest, PluginReadResponse, PluginSearchRequest, PluginSearchResponse,
    PluginSourceAddRequest, PluginSourceAddResponse, PluginSourceListRequest,
    PluginSourceListResponse, PluginSourceRefreshRequest, PluginSourceRefreshResponse,
    PluginSourceRemoveRequest, PluginSourceRemoveResponse, PluginUninstallRequest,
    PluginUninstallResponse, PluginUpdateRequest, PluginUpdateResponse,
};
use tokio::sync::{Mutex, OwnedMutexGuard, RwLock};

#[derive(Clone)]
pub struct PluginManagerService {
    pub(in crate::plugins) manager: PluginManager,
    pub(crate) execution_gate: Arc<RwLock<()>>,
    // Serialize publication and credential recovery across management calls.
    publication: Arc<Mutex<()>>,
    pub(in crate::plugins) mcp: Option<McpContext>,
    pub(in crate::plugins) browser: Option<Arc<talos_browser::BrowserRuntime>>,
    pub(in crate::plugins) preparation_slots: Arc<tokio::sync::Semaphore>,
    pub(in crate::plugins) preparations: Arc<
        std::sync::Mutex<
            std::collections::BTreeMap<String, super::configuration::PendingPluginChange>,
        >,
    >,
}

#[derive(Clone)]
pub(in crate::plugins) struct McpContext {
    pub runtime: Arc<talos_mcp::TalosMcpRuntime>,
    pub credentials: super::McpCredentialStore,
    pub oauth: Arc<super::oauth::OAuthAttempts>,
}

impl PluginManagerService {
    pub fn new(config: PluginsRuntimeConfig, skills: SkillsRuntimeConfig) -> Self {
        Self {
            manager: PluginManager::new(config).with_max_skill_md_bytes(skills.max_skill_md_bytes),
            execution_gate: Arc::default(),
            publication: Arc::default(),
            mcp: None,
            browser: None,
            preparations: Arc::default(),
            preparation_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        }
    }

    pub fn with_manager(manager: PluginManager) -> Self {
        Self {
            manager,
            execution_gate: Arc::default(),
            publication: Arc::default(),
            mcp: None,
            browser: None,
            preparations: Arc::default(),
            preparation_slots: Arc::new(tokio::sync::Semaphore::new(4)),
        }
    }

    #[must_use]
    pub fn with_browser(mut self, browser: Arc<talos_browser::BrowserRuntime>) -> Self {
        self.browser = Some(browser);
        self
    }

    /// Startup composition uses the installed Plugin revision, never a hardcoded library version.
    pub async fn initialize_browser_environment(&self) -> TalosResult<()> {
        if let (Some(browser), Some((installation, lock))) = (
            &self.browser,
            self.manager.installed_browser_requirements()?,
        ) {
            if let Some(prepared) = browser.reuse_browser_environment(&lock).await? {
                self.activate_installed_browser(installation, prepared)
                    .await?;
            }
        }
        Ok(())
    }

    /// Startup repair observes cancellation between source, install and environment stages.
    /// Callers must await completion after cancellation so blocking writes remain joined.
    pub async fn bootstrap_official_browser(
        &self,
        stop: &tokio_util::sync::CancellationToken,
    ) -> TalosResult<()> {
        if stop.is_cancelled() {
            return Ok(());
        }
        if self.manager.installed_browser_requirements()?.is_none() {
            let manager = self.manager.clone();
            tokio::task::spawn_blocking(move || {
                let source = talos_config::official_mcp_source();
                let source_id = manager.list_sources(PluginSourceListRequest { node_id: None })?
                    .sources.into_iter().find(|record| {
                        matches!(&record.location, talos_types::MarketplaceSourceLocation::Git {url, reference}
                            if *url == source.url && *reference == source.reference)
                            && record.sparse_paths == source.sparse_paths
                    }).ok_or_else(|| talos_error::TalosError::internal("Official MCP source is unavailable."))?.id;
                manager.refresh_source(PluginSourceRefreshRequest { node_id: None, source_id })
            }).await.map_err(|error| {
                talos_error::TalosError::internal_with_source("Official MCP discovery could not finish.", error)
            })??;
            if stop.is_cancelled() {
                return Ok(());
            }
            if let Some(request) = self.manager.default_browser_install_request()? {
                self.install(request).await?;
            }
        }
        if stop.is_cancelled() {
            return Ok(());
        }
        if let (Some(browser), Some((installation, lock))) = (
            &self.browser,
            self.manager.installed_browser_requirements()?,
        ) {
            if let Some(prepared) = browser.prepare_browser_environment(&lock).await? {
                self.activate_installed_browser(installation, prepared)
                    .await?;
            }
        }
        Ok(())
    }

    async fn activate_installed_browser(
        &self,
        installation: talos_types::PluginInstall,
        prepared: talos_browser::PreparedBrowserEnvironment,
    ) -> TalosResult<()> {
        let _guard = self.try_begin_publication()?;
        if self
            .manager
            .installed_browser_requirements()?
            .map(|(current, _)| current)
            != Some(installation)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Browser changed during environment preparation.",
            ));
        }
        self.activate_prepared_browser(Some(prepared)).await
    }

    /// The node-local gate shared by execution and YAML config reload.
    pub fn execution_gate(&self) -> Arc<RwLock<()>> {
        self.execution_gate.clone()
    }

    /// Connects plugin publication and status to the application-owned MCP owner.
    pub fn with_mcp(
        mut self,
        runtime: Arc<talos_mcp::TalosMcpRuntime>,
        hook: talos_plugin::McpChangeHook,
        credentials: super::McpCredentialStore,
    ) -> Self {
        self.manager = self.manager.with_mcp_change_hook(hook);
        self.mcp = Some(McpContext {
            runtime,
            credentials,
            oauth: Arc::default(),
        });
        self
    }

    /// Serializes terminal connection shutdown with plugin/configuration commits.
    pub async fn shutdown_mcp(&self) -> TalosResult<()> {
        let execution = self.execution_gate.write().await;
        let publication = self.publication.lock().await;
        match &self.mcp {
            Some(context) => {
                let finishing = context.oauth.stop();
                let result = context.runtime.shutdown().await;
                drop(publication);
                drop(execution);
                for finished in finishing {
                    finished.cancelled().await;
                }
                context.oauth.tasks.wait().await;
                result
            }
            None => Ok(()),
        }
    }

    pub fn list_mcp_servers(
        &self,
        request: talos_types::McpServerListRequest,
    ) -> TalosResult<talos_types::McpServerListResponse> {
        self.mcp
            .as_ref()
            .ok_or_else(|| {
                talos_error::TalosError::new(
                    talos_error::ErrorCode::ServiceUnavailable,
                    "MCP management is not attached to this application.",
                )
            })?
            .runtime
            .list_servers(request)
    }

    pub fn list_sources(
        &self,
        request: PluginSourceListRequest,
    ) -> TalosResult<PluginSourceListResponse> {
        self.manager.list_sources(request)
    }

    pub fn add_source(
        &self,
        request: PluginSourceAddRequest,
    ) -> TalosResult<PluginSourceAddResponse> {
        self.manager.add_source(request).map(|mut response| {
            response
                .plugins
                .iter_mut()
                .for_each(super::redaction::plugin);
            response
        })
    }

    pub fn refresh_source(
        &self,
        request: PluginSourceRefreshRequest,
    ) -> TalosResult<PluginSourceRefreshResponse> {
        self.manager.refresh_source(request).map(|mut response| {
            response
                .plugins
                .iter_mut()
                .for_each(super::redaction::plugin);
            response
        })
    }

    pub fn remove_source(
        &self,
        request: PluginSourceRemoveRequest,
    ) -> TalosResult<PluginSourceRemoveResponse> {
        self.manager.remove_source(request)
    }

    pub fn search(&self, request: PluginSearchRequest) -> TalosResult<PluginSearchResponse> {
        self.manager.search(request).map(|mut response| {
            response
                .plugins
                .iter_mut()
                .for_each(super::redaction::plugin);
            response
        })
    }

    pub fn list_plugins(&self, request: PluginListRequest) -> TalosResult<PluginListResponse> {
        self.manager.list_plugins(request).map(|mut response| {
            response
                .plugins
                .iter_mut()
                .for_each(super::redaction::plugin);
            response
        })
    }

    pub fn read(&self, request: PluginReadRequest) -> TalosResult<PluginReadResponse> {
        super::redaction::read(self.manager.read(request)?)
    }

    pub async fn install(
        &self,
        request: PluginInstallRequest,
    ) -> TalosResult<PluginInstallResponse> {
        let prepared = self
            .prepare_change(agent_protocol::PluginChange::Install(request.clone()))
            .await?;
        self.install_prepared(request, prepared).await
    }

    pub(in crate::plugins) async fn install_prepared(
        &self,
        mut request: PluginInstallRequest,
        prepared: super::configuration::PreparedServiceChange,
    ) -> TalosResult<PluginInstallResponse> {
        let _guard = self.try_begin_publication()?;
        self.prepare_install_credentials(&mut request)?;
        let result = self
            .manager
            .install_prepared(request, prepared.plugin)
            .map(|mut response| {
                super::redaction::plugin(&mut response.plugin);
                response
            });
        self.recover_credentials();
        if result.is_ok() {
            self.activate_prepared_browser(prepared.environment).await?;
        }
        result
    }

    pub async fn update(&self, request: PluginUpdateRequest) -> TalosResult<PluginUpdateResponse> {
        let prepared = self
            .prepare_change(agent_protocol::PluginChange::Update(request.clone()))
            .await?;
        self.update_prepared(request, prepared).await
    }

    pub(in crate::plugins) async fn update_prepared(
        &self,
        request: PluginUpdateRequest,
        prepared: super::configuration::PreparedServiceChange,
    ) -> TalosResult<PluginUpdateResponse> {
        let _guard = self.try_begin_publication()?;
        let result = self
            .manager
            .update_prepared(request, prepared.plugin)
            .map(|mut response| {
                super::redaction::plugin(&mut response.plugin);
                response
            });
        self.recover_credentials();
        if result.is_ok() {
            self.activate_prepared_browser(prepared.environment).await?;
        }
        result
    }

    pub async fn uninstall(
        &self,
        request: PluginUninstallRequest,
    ) -> TalosResult<PluginUninstallResponse> {
        let _guard = self.try_begin_publication()?;
        let result = self.manager.uninstall(request);
        self.recover_credentials();
        result
    }

    pub async fn enable(&self, request: PluginEnableRequest) -> TalosResult<PluginEnableResponse> {
        let _guard = self.try_begin_publication()?;
        let mut response = self.manager.enable(request)?;
        if response.plugin.id.0 == talos_types::OFFICIAL_BROWSER_PLUGIN_ID {
            if let Some(browser) = &self.browser {
                browser.plugin_enabled().await?;
            }
        }
        super::redaction::plugin(&mut response.plugin);
        Ok(response)
    }

    pub async fn disable(
        &self,
        request: PluginDisableRequest,
    ) -> TalosResult<PluginDisableResponse> {
        let _guard = self.try_begin_publication()?;
        let result = self.manager.disable(request).map(|mut response| {
            super::redaction::plugin(&mut response.plugin);
            response
        });
        self.recover_credentials();
        let response = result?;
        if response.plugin.id.0 == talos_types::OFFICIAL_BROWSER_PLUGIN_ID {
            if let Some(browser) = &self.browser {
                browser.plugin_disabled().await?;
            }
        }
        Ok(response)
    }

    /// Serializes a local environment change or reads a snapshot between changes.
    /// Hold the guard until the change is published or the snapshot is captured.
    pub async fn begin_publication(&self) -> OwnedMutexGuard<()> {
        self.publication.clone().lock_owned().await
    }

    /// Keeps credential staging, manifest publication and recovery in one mutation.
    pub fn try_begin_publication(&self) -> TalosResult<OwnedMutexGuard<()>> {
        self.publication.clone().try_lock_owned().map_err(|_| {
            talos_error::TalosError::new(
                talos_error::ErrorCode::Conflict,
                "Another environment change is already being published",
            )
        })
    }

    pub fn skill_roots(&self, config: &SkillsRuntimeConfig) -> TalosResult<SkillRoots> {
        self.manager.skill_roots(config)
    }

    pub fn mcp_servers(&self) -> TalosResult<talos_plugin::McpDiscovery> {
        self.manager.mcp_servers()
    }
}

impl crate::workspace::SkillRootsProvider for PluginManagerService {
    fn skill_roots(&self, config: &SkillsRuntimeConfig) -> TalosResult<SkillRoots> {
        self.skill_roots(config)
    }
}
