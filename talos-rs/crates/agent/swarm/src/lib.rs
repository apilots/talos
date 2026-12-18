//! Swarm agent-team coordination service, declarative role templates, and reconciler.

mod add_action;
mod board_actions;
mod card_notice;
mod member_ops;
mod member_spawn;
pub mod ports;
mod prompt_builder;
#[cfg(feature = "test-support")]
pub use prompt_builder::MAX_BOARD_INJECTION_BYTES;
mod reconciler;
mod service;
mod settlement;
mod stall_monitor;
mod templates;
mod tool_actions;
mod turn_port;
#[doc(hidden)]
pub use templates::build_swarm_agent_path;
pub use turn_port::{SwarmActiveTurn, SwarmTurnPort};
mod worktree_ops;

pub use service::SwarmService;
pub use templates::{RoleCardinality, SwarmRoleTemplate};
