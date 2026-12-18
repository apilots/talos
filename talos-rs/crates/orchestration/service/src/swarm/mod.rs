//! Product adapters for the Agent-side Swarm engine.

pub(crate) mod bridge;
pub use talos_agent_swarm::{RoleCardinality, SwarmRoleTemplate, SwarmService};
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
