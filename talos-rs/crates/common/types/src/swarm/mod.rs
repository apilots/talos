//! Swarm team coordination contracts shared across stores, services, tools, and protocols.

mod actions;
mod api;
mod domain;

#[cfg(test)]
#[path = "swarm_tests.rs"]
mod tests;

pub use actions::*;
pub use api::*;
pub use domain::*;
