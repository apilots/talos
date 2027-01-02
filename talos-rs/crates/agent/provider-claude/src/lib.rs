//! Claude Code launch defaults for the shared ACP Provider.

use std::sync::Arc;

use talos_agent::AgentResult;
use talos_agent_provider_acp::{
    AcpInspectContext, AcpProvider, AcpProviderInspector, AcpProviderParams, InspectFuture,
    PermissionMapping, UserPermissionMode::*,
};
use talos_error::TalosResult;
use talos_types::{AgentAccountStatus, AgentBillingMode};

/// Adapter executable used when the launch command is not configured.
pub const DEFAULT_COMMAND: &str = talos_agent_provider_acp::provisioning::CLAUDE.command;

struct ClaudeInspector;

impl AcpProviderInspector for ClaudeInspector {
    fn account_status<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, AgentResult<Option<AgentAccountStatus>>> {
        Box::pin(async move {
            let acp = ctx.acp_account_status().await?;
            let billing_mode = cli_billing(ctx).await?;
            if acp.is_none() && billing_mode.is_none() {
                return Ok(None);
            }
            let mut status = acp.unwrap_or(AgentAccountStatus {
                authentication: None,
                billing_mode: None,
                quota: None,
            });
            status.billing_mode = billing_mode;
            Ok(Some(status))
        })
    }
}

// The adapter can describe a saved OAuth login while the CLI routes requests
// through an API token. Only the CLI text report identifies that active route.
async fn cli_billing(ctx: &AcpInspectContext<'_>) -> AgentResult<Option<AgentBillingMode>> {
    let executable = ctx
        .env
        .get("CLAUDE_CODE_EXECUTABLE")
        .map(std::ffi::OsString::from)
        .or_else(|| std::env::var_os("CLAUDE_CODE_EXECUTABLE"))
        .filter(|path| !path.to_string_lossy().trim().is_empty())
        .map(std::path::PathBuf::from)
        .unwrap_or_else(|| "claude".into());
    #[cfg(windows)]
    let executable = talos_fs::find_executable_in_env(&executable, ctx.env).unwrap_or(executable);
    let output = ctx
        .cli_output(
            &executable,
            &["auth", "status", "--text"],
            std::time::Duration::from_secs(5),
        )
        .await?;
    Ok(parse_billing(&output))
}

fn parse_billing(report: &str) -> Option<AgentBillingMode> {
    let mut mode = None;
    for line in report.lines() {
        let Some((key, value)) = line.split_once(':') else {
            continue;
        };
        match (key.trim(), value.trim()) {
            ("API provider", "firstParty" | "Anthropic") => {}
            ("API key" | "API provider" | "Gateway URL", value) if !value.is_empty() => {
                return Some(AgentBillingMode::ApiKey)
            }
            ("Auth token", "ANTHROPIC_AUTH_TOKEN" | "apiKeyHelper") => {
                return Some(AgentBillingMode::ApiKey)
            }
            (
                "Login method",
                "Claude Pro" | "Claude Max" | "Claude Ultra" | "Claude Team" | "Claude Enterprise",
            ) => mode = Some(AgentBillingMode::Subscription),
            _ => {}
        }
    }
    mode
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
        .supports_prewarm()
        .supports_compaction()
        .with_primary_modes(&["plan", "default"])
        .with_terminal_stop_grace(std::time::Duration::from_millis(250))
        .with_inspector(Arc::new(ClaudeInspector)))
}

#[cfg(test)]
#[path = "billing_tests.rs"]
mod tests;
