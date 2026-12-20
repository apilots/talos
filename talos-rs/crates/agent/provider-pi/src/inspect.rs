//! Pi exposes model routes through ACP and credential readiness through its CLI.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

use futures_util::{future, stream, StreamExt, TryStreamExt};
use serde::Deserialize;
use talos_agent_provider_acp::{AcpInspectContext, AcpProviderInspector, InspectFuture};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentAccountStatus, AgentAuthenticationState, AgentBillingMode, AgentProviderAccount,
};

const ACCOUNT_BUDGET: Duration = Duration::from_secs(10);

pub(crate) struct PiInspector;

impl AcpProviderInspector for PiInspector {
    fn catalog_accounts<'a>(
        &'a self,
        ctx: &'a AcpInspectContext<'a>,
    ) -> InspectFuture<'a, TalosResult<Vec<AgentProviderAccount>>> {
        Box::pin(async move {
            let models = ctx
                .options
                .iter()
                .filter(|option| option.category.as_deref() == Some("model"))
                .flat_map(|option| &option.choices)
                .map(|choice| choice.value.as_str());
            let providers = model_providers(models);
            if providers.is_empty() {
                return Ok(Vec::new());
            }
            // Match pi-acp's executable selection without interpreting a shell command.
            let executable = ctx
                .env
                .get("PI_ACP_PI_COMMAND")
                .map(PathBuf::from)
                .or_else(|| std::env::var_os("PI_ACP_PI_COMMAND").map(PathBuf::from))
                .unwrap_or_else(|| if cfg!(windows) { "pi.cmd" } else { "pi" }.into());
            #[cfg(windows)]
            let executable =
                talos_fs::find_executable_in_env(&executable, ctx.env).unwrap_or(executable);
            // Run checks concurrently, but emit accounts in sorted provider order.
            let checks = providers
                .into_iter()
                .map(|provider| check_account(ctx, &executable, provider))
                .collect::<Vec<_>>();
            let accounts = stream::iter(checks)
                .buffered(4)
                .try_filter_map(|account| future::ready(Ok(account)))
                .try_collect();
            tokio::time::timeout(ACCOUNT_BUDGET, accounts)
                .await
                .map_err(|_| {
                    TalosError::new(ErrorCode::Timeout, "The Pi account check timed out.")
                })?
        })
    }
}

async fn check_account(
    ctx: &AcpInspectContext<'_>,
    executable: &Path,
    provider: &str,
) -> TalosResult<Option<AgentProviderAccount>> {
    let (exit, output) = ctx
        .cli_output_with_status(
            executable,
            &[
                "auth",
                "check",
                "--provider",
                provider,
                "--json",
                "--no-refresh",
            ],
            ACCOUNT_BUDGET,
        )
        .await?;
    parse_account(provider, exit.code(), &output)
}

fn model_providers<'a>(models: impl Iterator<Item = &'a str>) -> BTreeSet<&'a str> {
    models
        .filter_map(|id| {
            let (provider, model) = id.split_once('/')?;
            // Only accept provider slugs, never CLI switches or user identifiers.
            (!model.is_empty()
                && provider.starts_with(|c: char| c.is_ascii_alphanumeric())
                && provider
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, b'-' | b'_' | b'.')))
            .then_some(provider)
        })
        .collect()
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct AuthCheck {
    provider: String,
    status: String,
    auth_type: Option<String>,
}

fn parse_account(
    provider: &str,
    exit: Option<i32>,
    output: &str,
) -> TalosResult<Option<AgentProviderAccount>> {
    let failure = || {
        TalosError::new(
            ErrorCode::ProviderUnavailable,
            "Could not verify the Pi account status.",
        )
    };
    let check: AuthCheck = serde_json::from_str(output).map_err(|_| failure())?;
    if check.provider != provider {
        return Err(failure());
    }
    match (exit, check.status.as_str()) {
        (Some(1), "not_ready") => return Ok(None),
        (Some(0), "ready") => {}
        _ => return Err(failure()),
    }
    // Credential type alone does not establish a billing plan for arbitrary services.
    let (label, billing_mode) = match (provider, check.auth_type.as_deref()) {
        ("deepseek", Some("api_key")) => ("DeepSeek", Some(AgentBillingMode::ApiKey)),
        ("google-ai-ultra", Some("oauth")) => {
            ("Google AI Ultra", Some(AgentBillingMode::Subscription))
        }
        _ => (provider, None),
    };
    Ok(Some(AgentProviderAccount {
        label: Some(label.to_owned()),
        status: AgentAccountStatus {
            authentication: Some(AgentAuthenticationState::Authenticated),
            billing_mode,
            quota: None,
        },
    }))
}

#[cfg(test)]
#[path = "inspect_tests.rs"]
mod tests;
