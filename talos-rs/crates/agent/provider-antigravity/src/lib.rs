//! Antigravity launch defaults for the shared ACP Provider.

use talos_agent_provider_acp::{AcpProvider, AcpProviderParams};
use talos_error::TalosResult;

/// Prepare Antigravity without starting its process.
///
/// An omitted command uses the official
/// [`agy acp`](https://antigravity.google/docs/cli/acp/) entrypoint. Explicit
/// arguments and Provider identity are preserved.
pub fn create(mut params: AcpProviderParams) -> TalosResult<AcpProvider> {
    if params.command.as_os_str().is_empty() {
        params.command = "agy".into();
        if params.args.is_empty() {
            params.args.push("acp".into());
        }
    }
    AcpProvider::with_v1_fallback(params)
}
