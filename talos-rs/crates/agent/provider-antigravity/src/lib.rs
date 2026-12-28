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
    let skip_permissions = |arg: &String| {
        arg == "--dangerously-skip-permissions" || arg == "--dangerously-skip-permissions=true"
    };
    let has_skip_permissions = params.args.iter().any(skip_permissions);
    let primary_launch = has_skip_permissions.then(|| {
        let args = params
            .args
            .iter()
            .filter(|arg| !skip_permissions(arg))
            .cloned()
            .collect::<Vec<_>>();
        (params.command.clone(), args, params.env.clone())
    });
    let permissions = if has_skip_permissions {
        PermissionMapping::FixedFullAccess
    } else {
        PermissionMapping::Modes(&[(AskForApproval, "default"), (ApproveForMe, "auto")])
    };
    let mut provider = AcpProvider::with_compatibility_negotiation(params, permissions)?
        .discover_on_new()
        .supports_compaction()
        .supports_concurrent_prompts()
        .with_primary_modes(&["default"])
        .with_inspector(Arc::new(inspect::AntigravityInspector));
    if let Some((command, args, env)) = primary_launch {
        provider = provider.with_primary_launch(command, args, env)?;
    }
    Ok(provider)
}
