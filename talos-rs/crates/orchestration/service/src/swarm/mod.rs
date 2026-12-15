//! Swarm agent-team coordination service, declarative role templates, and reconciler.

mod add_action;
mod board_actions;
mod card_notice;
mod member_ops;
mod member_spawn;
mod prompt_builder;
mod reconciler;
mod service;
mod settlement;
mod stall_monitor;
mod templates;
mod tool_actions;
mod worktree_ops;

pub use reconciler::SwarmReconciler;
pub use service::SwarmService;
pub use templates::{RoleCardinality, SwarmRoleTemplate};

use talos_types::SwarmMemberRole;

/// Role-scoped Swarm tool visibility for a given Session.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SwarmToolVisibility {
    Hidden,
    Member(SwarmMemberRole),
    Coordinator,
}

#[cfg(test)]
#[path = "add_rollback_tests.rs"]
mod add_rollback_tests;
#[cfg(test)]
#[path = "resilience_tests.rs"]
mod resilience_tests;
#[cfg(test)]
#[path = "resume_tests.rs"]
mod resume_tests;
#[cfg(test)]
#[path = "service_tests.rs"]
mod service_tests;
#[cfg(test)]
#[path = "test_fixture_tests.rs"]
mod test_fixture;
