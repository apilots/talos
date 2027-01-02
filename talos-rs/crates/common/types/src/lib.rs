//! Talos Common Types
//!
//! Defines common types and ID structures.

pub use talos_error::{TalosError, TalosResult};

pub mod agent_input;
mod artifact;
pub use artifact::*;
pub mod auth_api;
mod automation;
mod automation_action;
mod automation_command;
mod automation_intent;
#[cfg(test)]
mod automation_tests;
pub mod browser;
mod builtin_job;
pub mod computer_routes;
pub mod config_api;
pub mod connection;
pub mod event_api;
pub mod file_api;
pub mod file_preview;
pub mod fs;
pub mod git_checkout;
pub mod harness_gateway;
pub mod ids;
pub mod mcp;
pub mod mcp_credentials;
pub mod message_queue;
pub mod model;
pub mod node;
pub mod plugin;
pub mod preview_route;
pub mod profile_api;
mod response;
pub mod runtime;
pub mod schema;
pub mod session;
mod session_send;
mod session_tool;
pub mod skills;
pub mod subagent;
pub mod swarm;
pub mod talos;
mod talos_content_display;
pub mod tool_prompt;
pub mod turn_api;
pub mod usage;
pub mod user_action;
mod worktree;

pub use agent_input::*;
pub use auth_api::*;
pub use automation::*;
pub use automation_action::*;
pub use automation_command::*;
pub use automation_intent::explicit_automation_mode;
pub use browser::*;
pub use builtin_job::*;
pub use computer_routes::*;
pub use config_api::*;
pub use connection::*;
pub use event_api::*;
pub use file_api::*;
pub use file_preview::*;
pub use fs::*;
pub use git_checkout::*;
pub use ids::*;
pub use mcp::*;
pub use mcp_credentials::*;
pub use message_queue::*;
pub use model::*;
pub use node::*;
pub use plugin::*;
pub use preview_route::PreviewSubdomainRoute;
pub use profile_api::*;
pub use response::ApiResponse;
pub use runtime::*;
pub use session::*;
pub use session_send::*;
pub use session_tool::*;
pub use skills::*;
pub use subagent::*;
pub use talos::*;
pub use turn_api::*;
pub use usage::*;
pub use user_action::*;
pub use worktree::*;

#[cfg(test)]
#[path = "types_tests.rs"]
mod tests;

mod desktop;
pub use desktop::*;

mod timeline_cursor;
pub use timeline_cursor::TimelineEventId;

mod session_execution;
pub use session_execution::SessionHistoryCursor;

mod browser_action;
pub use browser_action::*;
mod browser_host;
pub use browser_host::*;

mod tool_file;
pub use tool_file::{ToolInputFile, ToolOutputFile};

mod agent;
pub use agent::*;
