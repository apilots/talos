mod catalog;
mod configuration;
pub(crate) mod credentials;
mod facade;
pub(crate) mod mcp;
mod oauth;
pub(crate) mod oauth_relay;
mod redaction;
mod types;

pub use catalog::PluginManagerService;
pub use credentials::McpCredentialStore;
pub use mcp::prepare as prepare_mcp;
pub use oauth_relay::{McpCallbackBinding, McpCallbackListener, McpPersonalCallback};
pub use talos_mcp::mcp_relay_callback_uri;

#[cfg(test)]
mod mcp_callback_tests;
#[cfg(test)]
mod plugin_preparation_tests;

#[cfg(test)]
mod browser_tests;
