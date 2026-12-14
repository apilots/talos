//! Claude Code launch defaults for the shared ACP Provider.

use talos_agent_provider_acp::{
    AcpProvider, AcpProviderParams, PermissionMapping, UserPermissionMode::*,
};
use talos_error::TalosResult;

/// Use the ACP project's Claude Agent adapter without managing CLI settings.
pub fn create(mut params: AcpProviderParams) -> TalosResult<AcpProvider> {
    if params.command.as_os_str().is_empty() {
        params.command = "claude-agent-acp".into();
    }
    let permissions = PermissionMapping::Modes(&[
        (AskForApproval, "default"),
        (ApproveForMe, "auto"),
        (FullAccess, "bypassPermissions"),
    ]);
    // Claude acknowledges terminal/cancel before the CLI finishes stopping the
    // shell. Give it time to drain before the SDK reaps the adapter group.
    Ok(AcpProvider::new(params, permissions)?
        .supports_compaction()
        .with_terminal_stop_grace(std::time::Duration::from_millis(250)))
}
