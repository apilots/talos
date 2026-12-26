mod children;
mod create;
pub(crate) use create::CreateSessionRequest;
mod delete;
mod dream;
pub use dream::{DreamMemoryMaintenance, DreamMemoryMaintenanceReport};
mod execution_boundary;
mod fork;
pub(crate) mod history;
mod list;
mod resolution;
mod send;
mod service;
mod settings;
pub(crate) mod title;
mod types;
mod update;
mod worktree;

pub(crate) use execution_boundary::SessionExecutionOwnership;
pub(crate) use service::SessionService;
pub(crate) use types::{CreateSessionParams, PatchedSession};

#[cfg(test)]
mod binding_tests;
#[cfg(test)]
mod destruction_settlement_tests;
#[cfg(test)]
mod service_tests;
#[cfg(test)]
mod session_compatibility_tests;
#[cfg(test)]
mod session_deletion_tests;
#[cfg(test)]
mod session_patch_tests;
#[cfg(test)]
mod session_send_tests;
#[cfg(test)]
mod session_title_tests;
#[cfg(test)]
mod settings_refresh_tests;
