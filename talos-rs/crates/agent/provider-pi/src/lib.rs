//! Pi launch defaults for the shared ACP Provider.

mod inspect;

use std::sync::Arc;

use talos_agent_provider_acp::{AcpProvider, AcpProviderParams, PermissionMapping};
use talos_error::TalosResult;

/// Adapter executable used when the launch command is not configured.
pub const DEFAULT_COMMAND: &str = talos_agent_provider_acp::provisioning::PI.command;

/// Prepare Pi without starting its process.
///
/// An omitted command uses the community
/// [`pi-acp`](https://github.com/svkozak/pi-acp) adapter. Explicit launch
/// configuration and Provider identity are preserved.
pub fn create(mut params: AcpProviderParams) -> TalosResult<AcpProvider> {
    if params.command.as_os_str().is_empty() {
        params.command = DEFAULT_COMMAND.into();
    }
    let permissions = PermissionMapping::FixedFullAccess;
    AcpProvider::with_compatibility_negotiation(params, permissions).map(|provider| {
        provider
            .discover_on_new()
            .with_inspector(Arc::new(inspect::PiInspector))
    })
}
