//! Claude Code launch defaults for the shared ACP Provider.

use talos_agent_provider_acp::{AcpProvider, AcpProviderParams};
use talos_error::TalosResult;

/// Use the ACP project's Claude Agent adapter without managing CLI settings.
pub fn create(mut params: AcpProviderParams) -> TalosResult<AcpProvider> {
    if params.command.as_os_str().is_empty() {
        params.command = "claude-agent-acp".into();
    }
    AcpProvider::new(params)
}
