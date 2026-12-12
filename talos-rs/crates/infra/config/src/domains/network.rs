use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use talos_error::{TalosError, TalosResult};
use ts_rs::TS;

/// Gateway configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    /// Listen host
    #[serde(default = "default_host")]
    pub host: String,

    /// Listen port
    #[serde(default = "default_port")]
    pub port: u16,

    /// Enable gateway auth checks.
    #[serde(default)]
    pub auth: bool,
    // User PAT support is part of auth middleware path and is enabled together with `auth`.
    // There is no separate on/off toggle currently for PATs.
}

fn default_host() -> String {
    "127.0.0.1".to_string()
}

fn default_port() -> u16 {
    18789
}

impl Default for GatewayConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            auth: false,
        }
    }
}

/// Channel configurations
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct ChannelsConfig {
    pub whatsapp: ChannelConfig,
    pub telegram: TelegramChannelsConfig,
    pub discord: ChannelConfig,
    pub feishu: ChannelConfig,
}

/// Generic channel configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChannelConfig {
    #[serde(default)]
    pub enabled: bool,
    #[serde(default)]
    pub token: Option<String>,
    #[serde(default)]
    pub allow_from: Vec<String>,
    /// DM policy: open/pairing/allowlist
    #[serde(default = "default_dm_policy")]
    pub dm_policy: DmPolicy,
    /// DM scope: per_channel_peer_topic/per_channel_peer/main
    #[serde(default = "default_dm_scope")]
    pub dm_scope: DmScope,
}

impl Default for ChannelConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            token: None,
            allow_from: Vec::new(),
            dm_policy: default_dm_policy(),
            dm_scope: default_dm_scope(),
        }
    }
}

/// Telegram channels config (multi-account support)
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TelegramChannelsConfig {
    pub enabled: bool,
    pub token: Option<String>,
    pub allow_from: Vec<String>,
    /// DM policy: open/pairing/allowlist
    pub dm_policy: DmPolicy,
    /// Group policy: open/mention/allowlist
    pub group_policy: GroupPolicy,
    pub group_allow_from: Vec<String>,
    /// DM scope: per_channel_peer_topic/per_channel_peer/main
    pub dm_scope: DmScope,
    /// Mode: polling/webhook
    pub mode: TelegramMode,
    pub webhook_url: Option<String>,
    pub webhook_secret: Option<String>,
    pub accounts: Vec<TelegramAccountConfig>,
}

/// Telegram account config
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TelegramAccountConfig {
    pub id: String,
    pub enabled: bool,
    pub token: Option<String>,
    pub token_file: Option<String>,
    /// DM policy: open/pairing/allowlist
    pub dm_policy: DmPolicy,
    /// Group policy: open/mention/allowlist
    pub group_policy: GroupPolicy,
    pub allow_from: Vec<String>,
    pub group_allow_from: Vec<String>,
    /// Mode: polling/webhook
    pub mode: TelegramMode,
    pub webhook_url: Option<String>,
    pub groups: Vec<TelegramGroupConfig>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum DmPolicy {
    #[default]
    Open,
    Pairing,
    Allowlist,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum GroupPolicy {
    Open,
    #[default]
    Mention,
    Allowlist,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum DmScope {
    #[default]
    PerChannelPeerTopic,
    PerChannelPeer,
    Main,
}

impl DmScope {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::PerChannelPeerTopic => "per_channel_peer_topic",
            Self::PerChannelPeer => "per_channel_peer",
            Self::Main => "main",
        }
    }
}

impl std::fmt::Display for DmScope {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum TelegramMode {
    #[default]
    Polling,
    Webhook,
}

/// Telegram group config
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TelegramGroupConfig {
    pub id: String,
    pub require_mention: bool,
    pub allow_from: Vec<String>,
    pub topics: Vec<TelegramTopicConfig>,
}

/// Telegram topic config
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct TelegramTopicConfig {
    pub id: String,
    pub require_mention: bool,
    pub allow_from: Vec<String>,
}

fn default_dm_policy() -> DmPolicy {
    DmPolicy::Open
}

fn default_group_policy() -> GroupPolicy {
    GroupPolicy::Mention
}

fn default_dm_scope() -> DmScope {
    DmScope::PerChannelPeerTopic
}

fn default_telegram_mode() -> TelegramMode {
    TelegramMode::Polling
}

impl Default for TelegramChannelsConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            token: None,
            allow_from: Vec::new(),
            dm_policy: default_dm_policy(),
            group_policy: default_group_policy(),
            group_allow_from: Vec::new(),
            dm_scope: default_dm_scope(),
            mode: default_telegram_mode(),
            webhook_url: None,
            webhook_secret: None,
            accounts: Vec::new(),
        }
    }
}

impl Default for TelegramAccountConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            enabled: true,
            token: None,
            token_file: None,
            dm_policy: default_dm_policy(),
            group_policy: default_group_policy(),
            allow_from: Vec::new(),
            group_allow_from: Vec::new(),
            mode: default_telegram_mode(),
            webhook_url: None,
            groups: Vec::new(),
        }
    }
}

impl Default for TelegramGroupConfig {
    fn default() -> Self {
        Self {
            id: String::new(),
            require_mention: true,
            allow_from: Vec::new(),
            topics: Vec::new(),
        }
    }
}

/// Identifies a concrete configured model under one Provider.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ModelRef {
    /// Provider configuration key used for routing.
    pub provider: String,
    /// Model identifier within the selected Provider.
    pub id: String,
}

/// LLM configuration
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
pub struct LlmConfig {
    /// Independently named connections using explicit wire protocols.
    #[serde(default)]
    pub custom_providers: BTreeMap<String, super::custom_provider::CustomProviderConfig>,
    /// Default provider
    #[serde(default = "default_provider")]
    pub provider: String,

    /// Default model
    #[serde(default = "default_model")]
    pub model: String,

    /// Anthropic config
    #[serde(default)]
    pub anthropic: ProviderConfig,

    /// OpenAI config
    #[serde(default)]
    pub openai: ProviderConfig,

    /// Bailian config
    #[serde(default)]
    pub bailian: ProviderConfig,

    /// DeepSeek config
    #[serde(default)]
    pub deepseek: ProviderConfig,

    /// Ollama config
    #[serde(default)]
    pub ollama: ProviderConfig,

    /// OpenRouter config
    #[serde(default)]
    pub openrouter: ProviderConfig,
}

fn default_provider() -> String {
    "anthropic".to_string()
}

fn default_model() -> String {
    "claude-3-5-sonnet".to_string()
}

impl Default for LlmConfig {
    fn default() -> Self {
        Self {
            custom_providers: BTreeMap::new(),
            provider: default_provider(),
            model: default_model(),
            anthropic: ProviderConfig::default(),
            openai: ProviderConfig::default(),
            bailian: ProviderConfig::default(),
            deepseek: ProviderConfig::default(),
            ollama: ProviderConfig::default(),
            openrouter: ProviderConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum LlmProtocol {
    Chat,
    Responses,
    Messages,
}

impl LlmProtocol {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Responses => "responses",
            Self::Messages => "messages",
        }
    }
}

impl std::fmt::Display for LlmProtocol {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.as_str())
    }
}

const PROVIDER_PROTOCOLS: &[(&str, LlmProtocol, &[LlmProtocol])] = {
    use LlmProtocol::{Chat, Messages, Responses};

    &[
        ("anthropic", Messages, &[Messages]),
        ("openai", Responses, &[Responses]),
        ("bailian", Chat, &[Chat]),
        ("deepseek", Chat, &[Chat, Messages]),
        ("ollama", Chat, &[Chat]),
        ("openrouter", Chat, &[Chat, Responses, Messages]),
    ]
};

/// Protocol capabilities exposed to configuration clients for one provider.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
pub struct ProviderProtocolCapabilities {
    pub default_protocol: LlmProtocol,
    pub protocols: Vec<LlmProtocol>,
}

fn provider_protocols(
    provider: &str,
) -> Option<&'static (&'static str, LlmProtocol, &'static [LlmProtocol])> {
    let provider = provider.trim();
    PROVIDER_PROTOCOLS
        .iter()
        .find(|(name, _, _)| name.eq_ignore_ascii_case(provider))
}

pub fn default_llm_protocol(provider: &str) -> Option<LlmProtocol> {
    provider_protocols(provider).map(|(_, default_protocol, _)| *default_protocol)
}

pub fn allowed_llm_protocols(provider: &str) -> Option<&'static [LlmProtocol]> {
    provider_protocols(provider).map(|(_, _, protocols)| *protocols)
}

/// Returns the complete provider protocol matrix from the validation source of truth.
pub fn provider_protocol_capabilities() -> BTreeMap<String, ProviderProtocolCapabilities> {
    PROVIDER_PROTOCOLS
        .iter()
        .map(|(provider, default_protocol, protocols)| {
            (
                (*provider).to_string(),
                ProviderProtocolCapabilities {
                    default_protocol: *default_protocol,
                    protocols: protocols.to_vec(),
                },
            )
        })
        .collect()
}

pub fn effective_llm_protocol(provider: &str, config: &ProviderConfig) -> Option<LlmProtocol> {
    config.protocol.or_else(|| default_llm_protocol(provider))
}

pub fn llm_provider_supports_protocol(provider: &str, protocol: LlmProtocol) -> bool {
    allowed_llm_protocols(provider).is_some_and(|allowed| allowed.contains(&protocol))
}

/// Deadlines for model HTTP requests, in seconds.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderHttpTimeouts {
    /// Maximum connection establishment time.
    #[ts(type = "number")]
    pub connect_secs: u64,
    /// Total nonstream request time, including headers and response body.
    #[ts(type = "number")]
    pub response_secs: u64,
    /// Maximum time without incoming HTTP bytes, including initial headers.
    #[ts(type = "number")]
    pub stream_idle_secs: u64,
    /// Total lifetime of one streaming HTTP request, not a persistent connection.
    #[ts(type = "number")]
    pub stream_total_secs: u64,
}

impl Default for ProviderHttpTimeouts {
    fn default() -> Self {
        Self {
            connect_secs: 10,
            response_secs: 120,
            stream_idle_secs: 90,
            stream_total_secs: 900,
        }
    }
}

impl ProviderHttpTimeouts {
    pub fn validate(&self) -> talos_error::TalosResult<()> {
        if [
            self.connect_secs,
            self.response_secs,
            self.stream_idle_secs,
            self.stream_total_secs,
        ]
        .into_iter()
        .any(|secs| secs == 0)
        {
            return Err(talos_error::TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "HTTP timeouts must be positive seconds",
            ));
        }
        Ok(())
    }
}

/// Retry only eligible HTTP rejections; never retry an accepted response or transport failure.
#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct ProviderHttpRetry {
    pub max_attempts: u32,
    pub default_delay_seconds: u32,
    pub max_delay_seconds: u32,
}
impl Default for ProviderHttpRetry {
    fn default() -> Self {
        Self {
            max_attempts: 6,
            default_delay_seconds: 5,
            max_delay_seconds: 60,
        }
    }
}
impl ProviderHttpRetry {
    pub fn validate(&self) -> TalosResult<()> {
        if self.max_attempts == 0
            || self.default_delay_seconds == 0
            || self.max_delay_seconds < self.default_delay_seconds
        {
            return Err(TalosError::new(
                talos_error::ErrorCode::InvalidRequest,
                "HTTP retry requires positive attempts/delay and maximum delay >= default.",
            ));
        }
        Ok(())
    }
}

/// Provider config
#[derive(Debug, Clone, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
pub struct ProviderConfig {
    /// Disable HTTPS certificate and hostname verification for this provider.
    #[serde(default)]
    pub tls_insecure_skip_verify: bool,

    /// Optional HTTP policy; native adapters retain their defaults when absent.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub http_timeouts: Option<ProviderHttpTimeouts>,

    #[serde(default)]
    #[ts(as = "Option<ProviderHttpRetry>", optional)]
    pub http_retry: ProviderHttpRetry,

    /// API key
    #[serde(default)]
    #[ts(optional)]
    pub api_key: Option<String>,

    /// Base URL for custom endpoint
    #[serde(default)]
    #[ts(optional)]
    pub base_url: Option<String>,

    /// Wire protocol used for this provider.
    #[serde(default)]
    #[ts(optional)]
    pub protocol: Option<LlmProtocol>,

    /// Provider-specific model metadata
    #[serde(default)]
    pub models: Vec<ProviderModelConfig>,
}

/// Explicit outbound assistant reasoning representation for custom Chat endpoints.
#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningReplay {
    #[default]
    ProtocolDefault,
    Omit,
    Reasoning,
    ReasoningContent,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
#[serde(deny_unknown_fields)]
pub struct ProviderModelConfig {
    /// Only custom Chat providers may override the protocol's reasoning replay.
    #[serde(default)]
    #[ts(as = "Option<ReasoningReplay>", optional)]
    pub reasoning_replay: ReasoningReplay,
    /// Optional JSON request-body extensions; never credentials or runtime history.
    #[serde(default)]
    #[ts(type = "Record<string, unknown>")]
    pub request_parameters: BTreeMap<String, serde_json::Value>,
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub context_window: u32,
    #[serde(default)]
    pub reasoning: bool,
    #[serde(default)]
    pub reasoning_effort: ReasoningEffort,
    /// Accepted effort levels, independent of configured thinking switches.
    /// Omitted/null permits the four standard levels; Max requires an explicit entry.
    /// An empty list explicitly disables graded effort.
    #[serde(default)]
    #[ts(optional = nullable)]
    pub reasoning_efforts: Option<Vec<ReasoningEffort>>,
    #[serde(default)]
    pub speed: ModelSpeed,
    #[serde(default)]
    pub input: Vec<ModelInputKind>,
    #[serde(default)]
    pub cost: ModelCostConfig,
}

impl ProviderModelConfig {
    pub fn display_name(&self) -> &str {
        if self.name.trim().is_empty() {
            self.id.as_str()
        } else {
            self.name.as_str()
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ReasoningEffort {
    Light,
    #[default]
    Medium,
    High,
    #[serde(rename = "xhigh")]
    XHigh,
    Max,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelSpeed {
    #[default]
    Standard,
    Fast,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelInputKind {
    Text,
    Image,
    Audio,
    Video,
    File,
}

#[derive(Debug, Clone, Serialize, Deserialize, JsonSchema, TS, PartialEq)]
pub struct ModelCostConfig {
    #[serde(default)]
    pub input: f64,
    #[serde(default)]
    pub output: f64,
    #[serde(default)]
    pub cache_read: f64,
    #[serde(default)]
    pub cache_write: f64,
}

impl Default for ModelCostConfig {
    fn default() -> Self {
        Self {
            input: 0.0,
            output: 0.0,
            cache_read: 0.0,
            cache_write: 0.0,
        }
    }
}
