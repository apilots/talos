//! Antigravity launch defaults for the shared ACP Provider.

mod inspect;

use std::sync::Arc;

use talos_agent_provider_acp::{
    AcpProvider, AcpProviderParams, PermissionMapping, UserPermissionMode::*,
};
use talos_error::TalosResult;

/// Adapter executable used when the launch command is not configured.
pub const DEFAULT_COMMAND: &str = "agy";

/// Prepare Antigravity without starting its process.
///
/// An omitted command uses the official
/// [`agy acp`](https://antigravity.google/docs/cli/acp/) entrypoint. Explicit
/// arguments and Provider identity are preserved.
pub fn create(mut params: AcpProviderParams) -> TalosResult<AcpProvider> {
    if params.command.as_os_str().is_empty() {
        params.command = DEFAULT_COMMAND.into();
        if params.args.is_empty() {
            params.args.push("acp".into());
        }
    }
    let permissions = if params.args.iter().any(|arg| {
        arg == "--dangerously-skip-permissions" || arg == "--dangerously-skip-permissions=true"
    }) {
        PermissionMapping::FixedFullAccess
    } else {
        PermissionMapping::Modes(&[(AskForApproval, "default"), (ApproveForMe, "auto")])
    };
    AcpProvider::with_compatibility_negotiation(params, permissions).map(|provider| {
        provider
            .discover_on_new()
            .supports_compaction()
            .supports_concurrent_prompts()
            .with_inspector(Arc::new(inspect::AntigravityInspector))
    })
}
