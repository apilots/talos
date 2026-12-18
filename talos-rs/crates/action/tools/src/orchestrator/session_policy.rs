use crate::ToolContext;
use talos_config::ToolSandboxModeConfig;
use talos_types::UserPermissionMode;

/// Session communication uses the external execution policy, independently of reads.
pub(crate) fn session_send_policy(context: &ToolContext) -> talos_types::SessionToolSendPolicy {
    use talos_types::SessionToolSendPolicy;
    let Some(config) = context.kernel_config() else {
        return SessionToolSendPolicy::Deny;
    };
    if config.tools.sandbox_policy.default_mode == ToolSandboxModeConfig::ReadOnly {
        return SessionToolSendPolicy::Deny;
    }
    match context.sandbox_user_permission_mode() {
        UserPermissionMode::AskForApproval => SessionToolSendPolicy::RequireConfirmation,
        UserPermissionMode::ApproveForMe | UserPermissionMode::FullAccess => {
            SessionToolSendPolicy::Allow
        }
    }
}
