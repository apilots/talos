//! Codex launch defaults for the shared ACP Provider.

use std::sync::Arc;

use talos_agent::AgentResult;
use talos_agent_provider_acp::{
    AcpInspectContext, AcpProvider, AcpProviderInspector, AcpProviderParams, InspectFuture,
    PermissionMapping, UserPermissionMode::*,
};
use talos_error::TalosResult;
use talos_types::{AgentAccountStatus, AgentBillingMode};

/// Adapter executable used when the launch command is not configured.
pub const DEFAULT_COMMAND: &str = talos_agent_provider_acp::provisioning::CODEX.command;

struct CodexInspector;

impl AcpProviderInspector for CodexInspector {
    fn account_status<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<Option<AgentAccountStatus>>> {
        Box::pin(async move {
            let mut status = ctx.acp_account_status().await?;
            // Codex ACP reports plan quota pools for ChatGPT subscription accounts
            // without exposing a separate billing_mode field.
            if let Some(status) = status.as_mut() {
                if status.billing_mode.is_none()
                    && status.quota.as_ref().is_some_and(|pools| !pools.is_empty())
                {
                    status.billing_mode = Some(AgentBillingMode::Subscription);
                }
            }
            Ok(status)
        })
    }
}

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
    AcpProvider::new(params, permissions)
        .map(AcpProvider::supports_compaction)
        .map(|provider| provider.with_inspector(Arc::new(CodexInspector)))
}
