//! Durable Tunnel lifecycle management and provider boundary (feat-075 stage 3).
//!
//! Designed for Connections Control to call *after* authorization and lease checks.
//! Contains no HTTP handlers, authentication or public DTOs.

mod allocation;
use crate::control::DemandAuthorization;
mod cleanup;
mod cloudflare;
mod demand;
mod dispatch;
mod provider;
mod reconcile;
mod types;

pub use allocation::deterministic_allocation_name;
pub use cloudflare::{CloudflareConfig, CloudflareProvider};
pub use demand::ConnectorManager;
/// Existing pilot API.
pub type TunnelLifecycleManager = ConnectorManager;
pub use provider::{
    DeleteTunnelOutcome, EnsureTunnelRequest, InspectTunnelQuery, LifecycleClock, ProviderError,
    ProviderTunnelStatus, ProvisionedTunnel, SystemLifecycleClock, TunnelProvisioner,
};
pub use types::{
    ActivityReportOutcome, CleanupCandidate, CleanupRunReport, CleanupScanReport, DemandHandle,
    DemandRequest, DesiredHostTunnelState, DrainAckOutcome, HostActivityReport, HostDrainAck,
    HostReadinessReport, PlannedShutdownOutcome, PlannedShutdownRequest, PublishReadinessOutcome,
    ReconcileOutcome, ReleaseDemandOutcome, ReleaseDemandRequest, StartupRecoveryReport,
    TunnelLifecycleConfig, TunnelReadiness, UnlinkOutcome,
};
