//! Shared ACP SDK-backed Talos Agent Provider.

mod account;
mod binding;
mod catalog;
mod configuration;
mod connection;
mod files;
mod inspect;
mod interaction;
mod native;
mod output;
mod permissions;
mod prewarm;
mod prompt;
pub mod provisioning;
mod session;
mod snapshot;
mod work;

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use agent_client_protocol::AcpAgentConfig;
use talos_agent::{
    AgentCapabilities, AgentOperationControl, AgentProvider, AgentResult, AgentSessionContext,
    AgentUserActionKind, AgentUserContentKind,
};
use talos_error::{ErrorCode, TalosError};
use talos_memory::UserWorkspaceMemoryReader;
use tokio::sync::Mutex;

pub use account::AcpAuthAccount;
pub use binding::{
    check_working_directory_change, provider_id, AcpBindingKey, AcpBindingStore,
    InMemoryAcpBindingStore,
};
pub use configuration::ObservedThought;
pub use inspect::{AcpInspectContext, AcpProviderInspector, DefaultAcpInspector, InspectFuture};
pub use permissions::PermissionMapping;
pub use session::AcpSession;
pub use talos_types::UserPermissionMode;

/// Host-only collaborators. No launch credentials or Skill bodies in the provider cache.
#[derive(Clone)]
pub struct AcpHost {
    pub gateway: talos_types::harness_gateway::HarnessGateway,
    pub skill_roots: Arc<dyn Fn() -> AgentResult<talos_skills::SkillRoots> + Send + Sync>,
    pub git_config: Option<Arc<dyn Fn() -> AgentResult<talos_config::GitConfig> + Send + Sync>>,
}

/// Ordinary launch configuration and authorized runtime collaborators.
/// ACP SDK objects remain private to this library.
pub struct AcpProviderParams {
    pub host: Option<AcpHost>,
    pub provider_id: String,
    pub command: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, String>,
    pub state_root: PathBuf,
    pub binding_store: Arc<dyn AcpBindingStore>,
    pub attachment_reader: prompt::AttachmentReaderResolver,
    pub save_file: files::SaveFile,
    pub session_artifacts: bool,
    pub file_limits: talos_config::FileStorageLimits,
    pub memory_reader: Arc<dyn UserWorkspaceMemoryReader>,
}

type CachePolicy = Arc<dyn Fn() -> talos_config::AcpConfig + Send + Sync>;

/// Shared ACP implementation used by external Agent launch profiles.
#[derive(Clone)]
pub struct AcpProvider {
    idle: talos_config::AcpConfig,
    cache_policy: Option<CachePolicy>,
    discover_on_new: bool,
    terminal_stop_grace: Option<std::time::Duration>,
    concurrent_prompts: bool,
    capabilities: AgentCapabilities,
    inspector: Arc<dyn AcpProviderInspector>,
    inner: Arc<ProviderInner>,
}

pub(crate) fn is_primary_session(context: &AgentSessionContext) -> bool {
    context.session_kind == talos_types::SessionKind::Primary
}

pub(crate) const MAX_BACKGROUND_PROBE_DRAINS: usize = 4;

struct ProviderInner {
    host: Option<AcpHost>,
    provider_id: String,
    command: PathBuf,
    args: Vec<String>,
    env: BTreeMap<String, String>,
    launch: AcpAgentConfig,
    primary_launch: Option<AcpAgentConfig>,
    primary_preferred_modes: &'static [&'static str],
    allow_compatibility: bool,
    permissions: PermissionMapping,
    state_root: PathBuf,
    bindings: Arc<dyn AcpBindingStore>,
    attachment_reader: prompt::AttachmentReaderResolver,
    save_file: files::SaveFile,
    session_artifacts: bool,
    file_limits: talos_config::FileStorageLimits,
    memory_reader: Arc<dyn UserWorkspaceMemoryReader>,
    supports_prewarm: bool,
    probe_drains: Arc<tokio::sync::Semaphore>,
    prewarm: prewarm::PrewarmPool,
    catalogs: catalog::Catalogs,
    started: Mutex<Option<StartedProvider>>,
}

struct StartedProvider {
    control: AgentOperationControl,
    shutdown: tokio::sync::watch::Sender<()>,
}

impl ProviderInner {
    fn has_isolated_primary_process(&self) -> bool {
        self.primary_launch.is_some()
    }

    async fn connect(
        &self,
        concurrent_prompts: bool,
        session: Option<(&AgentOperationControl, talos_types::SessionKind)>,
    ) -> AgentResult<connection::Connection> {
        self.connect_with_kind(
            concurrent_prompts,
            session.map(|(control, _)| control),
            session.map(|(_, kind)| kind),
        )
        .await
    }

    pub(crate) async fn connect_for_prewarm(
        &self,
        concurrent_prompts: bool,
    ) -> AgentResult<connection::Connection> {
        self.connect_with_kind(
            concurrent_prompts,
            None,
            Some(talos_types::SessionKind::Standard),
        )
        .await
    }

    async fn connect_with_kind(
        &self,
        concurrent_prompts: bool,
        session_control: Option<&AgentOperationControl>,
        kind: Option<talos_types::SessionKind>,
    ) -> AgentResult<connection::Connection> {
        // Subscribe under the start lock, then negotiate independently of other Sessions.
        let (control, shutdown) = {
            let started = self.started.lock().await;
            let provider = started.as_ref().ok_or_else(|| {
                TalosError::new(
                    ErrorCode::ProviderUnavailable,
                    "ACP Provider has not started",
                )
            })?;
            (
                session_control.unwrap_or(&provider.control).clone(),
                provider.shutdown.subscribe(),
            )
        };
        let mut launch = match kind {
            Some(talos_types::SessionKind::Primary) => {
                self.primary_launch.as_ref().unwrap_or(&self.launch)
            }
            _ => &self.launch,
        }
        .clone();
        // A catalog probe or private Agent process must not inherit publication authority.
        if let (Some(talos_types::SessionKind::Standard), Some(host)) = (kind, &self.host) {
            let mut env = BTreeMap::new();
            host.gateway.apply(&mut env);
            launch = launch.envs(env);
        }
        connection::Connection::start(
            launch,
            self.allow_compatibility,
            concurrent_prompts,
            control,
            shutdown,
        )
        .await
    }
}

impl AcpProvider {
    /// Prepare an instance without starting a process or reading native history.
    pub fn new(params: AcpProviderParams, permissions: PermissionMapping) -> AgentResult<Self> {
        Self::prepare(params, false, permissions)
    }

    /// Allow negotiation with endpoints requiring an older protocol.
    pub fn with_compatibility_negotiation(
        params: AcpProviderParams,
        permissions: PermissionMapping,
    ) -> AgentResult<Self> {
        Self::prepare(params, true, permissions)
    }

    pub fn with_idle_limits(mut self, config: talos_config::AcpConfig) -> Self {
        self.idle = config;
        self
    }

    /// Read the published policy at request time without replacing live Sessions.
    pub fn with_cache_policy(
        mut self,
        policy: impl Fn() -> talos_config::AcpConfig + Send + Sync + 'static,
    ) -> Self {
        self.cache_policy = Some(Arc::new(policy));
        self
    }

    fn policy(&self) -> talos_config::AcpConfig {
        self.cache_policy.as_ref().map_or(self.idle, |read| read())
    }

    /// Allow cached discovery via a short-lived session when session/options is unavailable.
    pub fn discover_on_new(mut self) -> Self {
        self.discover_on_new = true;
        self
    }

    /// Opt in when closing a Session alone can leave detached shells behind.
    pub fn with_terminal_stop_grace(mut self, grace: std::time::Duration) -> Self {
        self.terminal_stop_grace = Some(grace);
        self
    }

    /// Opt in when the ACP agent supports explicit `/compact` context compaction.
    pub fn supports_compaction(mut self) -> Self {
        self.capabilities.context_compaction = true;
        self
    }

    /// Opt in when the endpoint accepts concurrent prompts for mid-Turn steering.
    pub fn supports_concurrent_prompts(mut self) -> Self {
        self.concurrent_prompts = true;
        self
    }

    /// Opt in to server-controlled first-turn prewarming for new Standard chats.
    pub fn supports_prewarm(mut self) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("AcpProvider is not shared during construction")
            .supports_prewarm = true;
        self
    }

    /// Attach a Provider-specific inspector for CLI fallbacks when ACP omits account/model metadata.
    pub fn with_inspector(mut self, inspector: Arc<dyn AcpProviderInspector>) -> Self {
        self.inspector = inspector;
        self
    }

    /// Configure ordered restrictive session mode IDs preferred for Primary Sessions.
    pub fn with_primary_modes(mut self, modes: &'static [&'static str]) -> Self {
        Arc::get_mut(&mut self.inner)
            .expect("AcpProvider is not shared during construction")
            .primary_preferred_modes = modes;
        self
    }

    /// Restrict process-wide settings for each Primary Session launch.
    pub fn with_primary_launch(
        mut self,
        command: PathBuf,
        args: Vec<String>,
        env: BTreeMap<String, String>,
    ) -> AgentResult<Self> {
        if command.as_os_str().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP Primary launch command must not be empty",
            ));
        }
        Arc::get_mut(&mut self.inner)
            .expect("AcpProvider is not shared during construction")
            .primary_launch = Some(Self::launch_config(command, args, env));
        Ok(self)
    }

    fn launch_config(
        command: PathBuf,
        args: Vec<String>,
        mut env: BTreeMap<String, String>,
    ) -> AcpAgentConfig {
        // The ACP SDK extends the process environment and has no env_remove.
        // Mask inherited host values even on launches without an attached Gateway.
        talos_types::harness_gateway::HarnessGateway::clear_overrides(&mut env);
        for name in talos_types::harness_gateway::HarnessGateway::RESERVED {
            if name != "TALOS_HOME" && std::env::var_os(name).is_some() {
                env.insert(name.to_owned(), String::new());
            }
        }
        AcpAgentConfig::new(command).args(args).envs(env)
    }

    fn prepare(
        params: AcpProviderParams,
        allow_compatibility: bool,
        permissions: PermissionMapping,
    ) -> AgentResult<Self> {
        if params.provider_id.trim().is_empty() || params.command.as_os_str().is_empty() {
            return Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "ACP Provider identity and command must not be empty",
            ));
        }
        if !params.state_root.is_absolute() {
            return Err(TalosError::new(
                ErrorCode::InvalidPath,
                "ACP Provider state directory must be absolute",
            ));
        }
        let mut rich_input = vec![AgentUserContentKind::File, AgentUserContentKind::Audio];
        if params.host.is_some() {
            rich_input.push(AgentUserContentKind::SkillSelection);
        }
        let mut env = params.env;
        talos_types::harness_gateway::HarnessGateway::clear_overrides(&mut env);
        Ok(Self {
            idle: Default::default(),
            cache_policy: None,
            discover_on_new: false,
            terminal_stop_grace: None,
            concurrent_prompts: false,
            capabilities: AgentCapabilities {
                rich_input,
                dynamic_input: true,
                context_compaction: false,
                native_sessions: true,
                user_actions: vec![
                    AgentUserActionKind::ExternalPermission,
                    AgentUserActionKind::Question,
                    AgentUserActionKind::Form,
                ],
                ..AgentCapabilities::default()
            },
            inspector: Arc::new(DefaultAcpInspector),
            inner: Arc::new(ProviderInner {
                provider_id: params.provider_id,
                command: params.command.clone(),
                args: params.args.clone(),
                launch: Self::launch_config(params.command, params.args, env.clone()),
                primary_launch: None,
                primary_preferred_modes: &[],
                env,
                host: params.host,
                allow_compatibility,
                permissions,
                state_root: params.state_root,
                bindings: params.binding_store,
                attachment_reader: params.attachment_reader,
                save_file: params.save_file,
                session_artifacts: params.session_artifacts,
                file_limits: params.file_limits,
                memory_reader: params.memory_reader,
                supports_prewarm: false,
                probe_drains: Arc::new(tokio::sync::Semaphore::new(MAX_BACKGROUND_PROBE_DRAINS)),
                prewarm: prewarm::PrewarmPool::default(),
                catalogs: catalog::Catalogs::default(),
                started: Mutex::new(None),
            }),
        })
    }
}

impl AgentProvider for AcpProvider {
    type Session = AcpSession;

    fn capabilities(&self) -> &AgentCapabilities {
        &self.capabilities
    }

    fn validate_skill_selection(&self, name: &str, path: &str) -> AgentResult<()> {
        let host = self.inner.host.as_ref().ok_or_else(|| {
            TalosError::new(
                ErrorCode::InvalidRequest,
                "This ACP Agent has no System Skill host.",
            )
        })?;
        talos_skills::validate_portable_selection(&(host.skill_roots)()?, name.trim(), path.trim())
    }

    fn idle_process_limits(&self) -> Option<(std::time::Duration, usize)> {
        Some((
            std::time::Duration::from_secs(self.idle.idle_timeout_secs),
            self.idle.max_idle_processes,
        ))
    }

    async fn start(&self, control: AgentOperationControl) -> AgentResult<()> {
        // Cold Session maintenance needs local bindings only. Keep the Provider
        // task scope for the first operation that needs the SDK connection.
        self.inner
            .started
            .lock()
            .await
            .get_or_insert(StartedProvider {
                control,
                shutdown: tokio::sync::watch::channel(()).0,
            });
        Ok(())
    }

    async fn prefetch_model_catalog(
        &self,
        workspace: &talos_config::EffectiveWorkspace,
    ) -> AgentResult<()> {
        if self.policy().model_catalog_ttl_secs != 0 {
            self.current_catalog(workspace).await?;
        }
        Ok(())
    }

    async fn model_catalog(
        &self,
        workspace: &talos_config::EffectiveWorkspace,
        provider_kind: talos_types::AgentProviderKind,
        bound_agent_id: Option<&str>,
        session_id: Option<&str>,
        cached: Option<&Self::Session>,
        refresh: bool,
    ) -> AgentResult<Option<talos_types::ModelListResponse>> {
        let Some(session_id) = session_id else {
            return self.provider_catalog(workspace, refresh).await.map(Some);
        };
        let scope = configuration::scope_hash(&self.inner, workspace);
        if let Some(hash) = scope {
            if let Some(catalog) = self.cached_catalog(hash) {
                configuration::hydrate_from_catalog(hash, &catalog.models);
            }
        }
        let (binding, cached) = {
            let binding_key = binding::AcpBindingKey::from_context(
                &self.inner.provider_id,
                &AgentSessionContext {
                    session_kind: talos_types::SessionKind::Standard,
                    workspace: workspace.clone(),
                    provider_kind,
                    bound_agent_id: bound_agent_id.map(str::to_owned),
                    session_id: session_id.into(),
                    definition: None,
                },
            );
            let binding =
                binding::Binding::load(self.inner.bindings.as_ref(), &binding_key).await?;
            let cached = cached.filter(|session| {
                session.matches_binding(&self.inner, &binding_key, &workspace.root)
            });
            (binding, cached)
        };
        let _inspection = match cached {
            Some(session) => Some(session.inspection.read().await),
            None => None,
        };
        let attached = match cached {
            Some(session) => session.existing_handle().await,
            None => None,
        };
        let mut probe = None;
        let connection = match attached {
            Some(handle) => handle,
            None => probe
                .insert(self.inner.connect(self.concurrent_prompts, None).await?)
                .handle()
                .ok_or_else(connection::disconnected)?,
        };
        let result = self
            .read_catalog(connection, workspace, scope, binding.as_ref(), refresh)
            .await;
        catalog::finish_probe(probe, &self.inner.probe_drains, result)
            .await
            .map(Some)
    }

    async fn provider_accounts(
        &self,
        workspace: &talos_config::EffectiveWorkspace,
        kind: talos_types::AgentProviderKind,
        refresh: bool,
    ) -> AgentResult<talos_types::AgentProviderAccountStatusResponse> {
        self.read_accounts(workspace, kind, refresh).await
    }

    async fn prewarm_standard_session(
        &self,
        workspace: &talos_config::EffectiveWorkspace,
    ) -> AgentResult<()> {
        if !self.inner.supports_prewarm {
            return Ok(());
        }
        let policy = self.policy();
        let debounce = std::time::Duration::from_millis(policy.prewarm_debounce_ms);
        let ttl = std::time::Duration::from_secs(policy.prewarm_ttl_secs);
        prewarm::PrewarmPool::schedule(
            &self.inner,
            self.concurrent_prompts,
            workspace,
            debounce,
            ttl,
        )
        .await
    }

    async fn discard_prewarm_standard_session(&self, workspace: &talos_config::EffectiveWorkspace) {
        if !self.inner.supports_prewarm {
            return;
        }
        self.inner.prewarm.discard_workspace(workspace);
    }

    async fn session(
        &self,
        context: AgentSessionContext,
        control: AgentOperationControl,
    ) -> AgentResult<Self::Session> {
        Ok(AcpSession::new(
            context,
            control,
            self.inner.clone(),
            self.inspector.clone(),
            self.terminal_stop_grace,
            self.concurrent_prompts,
            self.cache_policy.clone(),
        ))
    }

    fn force_session_cleanup_on_shutdown(&self) -> bool {
        true
    }

    async fn shutdown(&self, _control: AgentOperationControl) -> AgentResult<()> {
        self.inner.prewarm.discard_all();
        let started = self.inner.started.lock().await.take();
        if let Some(provider) = started {
            provider.shutdown.send_replace(());
            provider.shutdown.closed().await;
        }
        Ok(())
    }
}

impl AcpProvider {
    async fn read_catalog(
        &self,
        connection: connection::Handle,
        workspace: &talos_config::EffectiveWorkspace,
        scope: Option<[u8; 32]>,
        binding: Option<&binding::Binding>,
        refresh: bool,
    ) -> AgentResult<talos_types::ModelListResponse> {
        let live = binding.and_then(|b| connection.options(&b.session_id));
        let mut agent_options = match live {
            Some(options) if !refresh => configuration::project(&options)?,
            _ => {
                talos_fs::create_directory(&workspace.root, true)?;
                configuration::discover(&connection, workspace, self, refresh).await?
            }
        };
        let (permission_modes, default_permission_mode) = self.inner.permissions.catalog(
            &mut agent_options,
            binding.and_then(|b| b.restore_mode.as_deref()),
        );
        let id = agent_options
            .iter()
            .find_map(|option| match &option.current {
                talos_types::AgentConfigValue::Id(id)
                    if option.category.as_deref() == Some("model") =>
                {
                    Some(id.clone())
                }
                _ => None,
            })
            .unwrap_or_default();
        use talos_types::ModelInputKind;
        let prompt = connection.prompt_capabilities();
        let mut agent_input = vec![ModelInputKind::Text];
        if prompt.image.is_some() {
            agent_input.push(ModelInputKind::Image);
        }
        if prompt.audio.is_some() {
            agent_input.push(ModelInputKind::Audio);
        }
        if prompt.embedded_context.is_some() {
            agent_input.push(ModelInputKind::File);
        }
        let inspect_ctx = AcpInspectContext::new(
            &self.inner,
            &workspace.root,
            &agent_options,
            refresh,
            Some(&connection),
            self.inspector.as_ref(),
        );
        if let Some(hash) = scope {
            let thoughts = self.inspector.discover_model_thoughts(&inspect_ctx).await?;
            if !thoughts.is_empty() {
                configuration::record_discovered_thoughts(hash, thoughts);
            }
        }
        let (models, reasoning_effort) =
            configuration::models_for(&self.inner, workspace, &agent_options, &agent_input);
        let refreshed_at = snapshot::now_millis();
        let response = talos_types::ModelListResponse {
            permission_modes,
            default_permission_mode,
            agent_capabilities: Some(connection.capabilities()),
            agent_input,
            models,
            default_model_selection: talos_types::ModelSelection {
                model_ref: talos_types::ModelRef {
                    provider: self.inner.provider_id.clone(),
                    id,
                },
                reasoning_effort,
                agent_options: Some(BTreeMap::new()),
            },
            agent_options,
            accounts: Vec::new(),
            refreshed_at,
        };
        Ok(response)
    }
}

fn sdk_error(mut error: agent_client_protocol::Error) -> TalosError {
    use agent_client_protocol::ErrorCode as AcpError;
    let code = match error.code {
        AcpError::REQUEST_CANCELLED => ErrorCode::Cancelled,
        AcpError::AUTH_REQUIRED => ErrorCode::Unauthenticated,
        AcpError::RESOURCE_NOT_FOUND => ErrorCode::ResourceNotFound,
        AcpError::INVALID_REQUEST | AcpError::INVALID_PARAMS | AcpError::METHOD_NOT_FOUND => {
            ErrorCode::InvalidRequest
        }
        _ => ErrorCode::ProviderUnavailable,
    };
    // Drop terminal commands and environment before formatting or retaining the error source.
    if error.code == AcpError::AUTH_REQUIRED {
        error.data = None;
        if error.message.trim().is_empty() {
            error.message = error.code.to_string();
        }
    }
    TalosError::from_source(code, format!("ACP Agent operation failed: {error}"), error)
}

fn cancelled() -> TalosError {
    TalosError::new(ErrorCode::Cancelled, "ACP Agent operation was cancelled")
}

#[cfg(test)]
pub(crate) mod tests {
    pub(crate) struct DummyMemory;

    impl talos_memory::UserWorkspaceMemoryReader for DummyMemory {
        fn read<'a>(
            &'a self,
            _scope: &'a talos_memory::MemoryScope,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = talos_error::TalosResult<
                            talos_memory::UserWorkspaceMemorySnapshot,
                        >,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async {
                let template = talos_memory::UserWorkspaceMemoryDocument::template(
                    talos_memory::UserWorkspaceMemoryProducer::new(
                        talos_memory::MemoryProducer::User("user-1".to_string()),
                        0,
                    ),
                )
                .unwrap();
                Ok(talos_memory::UserWorkspaceMemorySnapshot::Missing { template })
            })
        }

        fn get_entry<'a>(
            &'a self,
            _scope: &'a talos_memory::MemoryScope,
            _key: &'a str,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = talos_error::TalosResult<
                            Option<talos_memory::UserWorkspaceMemoryEntry>,
                        >,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async { Ok(None) })
        }

        fn list_entries<'a>(
            &'a self,
            _scope: &'a talos_memory::MemoryScope,
            _query: talos_memory::UserWorkspaceMemoryEntryQuery,
        ) -> std::pin::Pin<
            Box<
                dyn std::future::Future<
                        Output = talos_error::TalosResult<
                            Vec<talos_memory::UserWorkspaceMemoryEntry>,
                        >,
                    > + Send
                    + 'a,
            >,
        > {
            Box::pin(async { Ok(Vec::new()) })
        }
    }

    #[test]
    fn preserves_authentication_error_without_rendering_auth_methods() {
        use agent_client_protocol::{Error, ErrorCode};
        let error = Error::new(ErrorCode::AUTH_REQUIRED, "Sign in to Pi")
            .data(serde_json::json!({"authMethods": [{"type": "terminal"}]}));
        let mapped = super::sdk_error(error);
        let message = mapped.to_string();
        let source = std::error::Error::source(&mapped).unwrap();
        assert!(!source.to_string().contains("authMethods"));
        assert!(!format!("{mapped:?}").contains("authMethods"));
        assert!(message.contains("Sign in to Pi"));
        assert!(!message.contains("authMethods"));
        let empty =
            Error::new(ErrorCode::AUTH_REQUIRED, "").data(serde_json::json!({"authMethods": []}));
        assert!(!super::sdk_error(empty).to_string().contains("authMethods"));
    }
}
