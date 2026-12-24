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
#[cfg(any(test, feature = "test-support"))]
pub use mcp::prepare as prepare_mcp;
#[cfg(not(any(test, feature = "test-support")))]
pub(crate) use mcp::prepare as prepare_mcp;
pub use oauth_relay::McpPersonalCallback;
pub use talos_mcp::mcp_relay_callback_uri;

#[cfg(test)]
mod mcp_callback_tests;
#[cfg(test)]
mod plugin_preparation_tests;
