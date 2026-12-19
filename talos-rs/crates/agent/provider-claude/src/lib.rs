//! Claude Code launch defaults for the shared ACP Provider.

use std::sync::Arc;

use talos_agent::AgentResult;
use talos_agent_provider_acp::{
    AcpInspectContext, AcpProvider, AcpProviderInspector, AcpProviderParams, InspectFuture,
    PermissionMapping, UserPermissionMode::*,
};
use talos_error::TalosResult;
use talos_types::{AgentAccountStatus, AgentAuthenticationState, AgentBillingMode};

/// Adapter executable used when the launch command is not configured.
pub const DEFAULT_COMMAND: &str = talos_agent_provider_acp::provisioning::CLAUDE.command;

struct ClaudeInspector;

impl AcpProviderInspector for ClaudeInspector {
    fn account_status<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<Option<AgentAccountStatus>>> {
        Box::pin(async move {
            let Some(mut status) = ctx.acp_account_status().await? else {
                return Ok(None);
            };
            if status.billing_mode.is_none()
                && status.authentication == Some(AgentAuthenticationState::Authenticated)
                && status.quota.as_ref().is_none_or(Vec::is_empty)
                && ctx
                    .env
                    .get("ANTHROPIC_API_KEY")
                    .is_some_and(|key| !key.trim().is_empty())
            {
                status.billing_mode = Some(AgentBillingMode::ApiKey);
            }
            Ok(Some(status))
        })
    }
}

/// Use the ACP project's Claude Agent adapter without managing CLI settings.
pub fn create(mut params: AcpProviderParams) -> TalosResult<AcpProvider> {
    if params.command.as_os_str().is_empty() {
        params.command = DEFAULT_COMMAND.into();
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
        .with_terminal_stop_grace(std::time::Duration::from_millis(250))
        .with_inspector(Arc::new(ClaudeInspector)))
}
