//! Talos Gateway HTTP Module
//!
//! Provides HTTP interface for the Talos gateway system.

#[cfg(feature = "relay-client")]
pub mod relay;
mod server;
mod thumbnail;
pub use thumbnail::render_thumbnail;

pub use server::{
    HttpServer, PersonalPreviewRoute, ServerLifecycle, ServerLifecycleState, SystemToken,
};

pub use server::computer_routing::{
    ProductRequestRouter, ProductRoute, ProductRouteFuture, SelectedComputer,
};

pub use server::remote_auth::{
    AuthorizedRemoteRequest, PrecheckedRemoteSession, RemoteIngressAuthority,
    RemotePrincipalClaims, RemoteRequestProof, RemoteRequestScope, RestrictedIngressConfig,
    VerifiedRemotePrincipal, HEADER_ROUTE_DEVICE_PROOF, HEADER_ROUTE_SESSION_TOKEN,
};
