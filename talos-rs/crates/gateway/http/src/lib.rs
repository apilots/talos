//! Talos Gateway HTTP Module
//!
//! Provides HTTP interface for the Talos gateway system.

#[cfg(feature = "relay-client")]
pub mod relay;
mod server;

pub use server::{
    HttpServer, PersonalPreviewRoute, ServerLifecycle, ServerLifecycleState, SystemToken,
};

pub use server::computer_routing::{
    ProductRequestRouter, ProductRoute, ProductRouteFuture, SelectedComputer,
};
