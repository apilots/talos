//! Codex launch defaults for the shared ACP Provider.

use std::sync::Arc;

use talos_agent_provider_acp::{
    AcpAuthAccount, AcpProvider, AcpProviderInspector, AcpProviderParams, PermissionMapping,
    UserPermissionMode::*,
};
use talos_error::TalosResult;
use talos_types::AgentBillingMode;

/// Adapter executable used when the launch command is not configured.
pub const DEFAULT_COMMAND: &str = talos_agent_provider_acp::provisioning::CODEX.command;

struct CodexInspector;

impl AcpProviderInspector for CodexInspector {
    fn billing_mode(&self, account: AcpAuthAccount<'_>) -> Option<AgentBillingMode> {
        // codex-acp sends the credential kind and plan in _auth/status_update.
        // Its standard auth/status response has only the display label.
        // A gateway can use the upstream ChatGPT login. Other stale account
        // metadata must not override the current standard label.
        let kind = match account.kind {
            Some("gateway") => return Some(AgentBillingMode::ApiKey),
            _ if account.label.is_empty() => return None,
            _ if account.different_label => None,
            kind => kind,
        };
        let plan = match kind {
            Some("api_key" | "external") => return Some(AgentBillingMode::ApiKey),
            None if matches!(
                account.label,
                "OpenAI API key"
                    | "OpenAI personal access token"
                    | "Custom model gateway"
                    | "JetBrains Air Gateway"
                    | "AWS Bedrock"
                    | "Google Cloud"
            ) =>
            {
                return Some(AgentBillingMode::ApiKey)
            }
            Some("account") => account
                .plan
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .or_else(|| account.label.trim().strip_prefix("ChatGPT "))?,
            None => account.label.trim().strip_prefix("ChatGPT ")?,
            _ => return None,
        };
        match plan
            .trim()
            .to_ascii_lowercase()
            .replace([' ', '_'], "")
            .as_str()
        {
            "go" | "plus" | "pro" | "prolite" | "promax" | "team" | "business" | "enterprise"
            | "edu" | "eduplus" | "edupro" => Some(AgentBillingMode::Subscription),
            _ => None,
        }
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
        .map(AcpProvider::supports_prewarm)
        .map(|provider| provider.with_primary_modes(&["read-only"]))
        .map(|provider| provider.with_inspector(Arc::new(CodexInspector)))
}

#[cfg(test)]
#[path = "billing_tests.rs"]
mod tests;
