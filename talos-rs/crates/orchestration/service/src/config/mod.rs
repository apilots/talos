//! Atomic node-local configuration preparation and publication.
mod facade;
mod service;
mod types;

pub use service::ConfigService;
pub use types::{ConfigReloadHook, ConfigReloadPlan, ConfigReloadTrigger};
