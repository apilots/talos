//! Codex launch defaults for the shared ACP Provider.

use talos_agent_provider_acp::{
    AcpProvider, AcpProviderParams, PermissionMapping, UserPermissionMode::*,
};
use talos_error::TalosResult;

/// Adapter executable used when the launch command is not configured.
pub const DEFAULT_COMMAND: &str = talos_agent_provider_acp::provisioning::CODEX.command;

/// Prepare Codex without starting its process.
///
/// An omitted command uses `codex-acp` from the maintained
/// [`@agentclientprotocol/codex-acp`](https://github.com/agentclientprotocol/codex-acp)
/// adapter. Explicit launch configuration and Provider identity are preserved.
pub fn create(mut params: AcpProviderParams) -> TalosResult<AcpProvider> {
    if params.command.as_os_str().is_empty() {
        params.command = DEFAULT_COMMAND.into();
    }
    let permissions = PermissionMapping::Modes(&[
        (AskForApproval, "workspace-write"),
        (ApproveForMe, "agent"),
        (FullAccess, "agent-full-access"),
    ]);
    AcpProvider::new(params, permissions).map(AcpProvider::supports_compaction)
}
