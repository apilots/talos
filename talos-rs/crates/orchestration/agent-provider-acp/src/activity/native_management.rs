//! Native binding replacement reads the existing Activity snapshot, including action history.

use super::*;

pub(super) fn require_quiescent(snapshot: &AgentSessionActivity) -> AgentResult<()> {
    if matches!(
        snapshot.foreground,
        AgentForegroundState::Running | AgentForegroundState::RequiresAction
    ) || snapshot.pending_actions.iter().any(|action| {
        !matches!(
            action.state,
            talos_types::UserActionState::Resolved | talos_types::UserActionState::Cancelled
        )
    }) || snapshot
        .background
        .as_ref()
        .is_some_and(|work| !work.is_empty())
        || snapshot.tools.iter().any(|tool| {
            matches!(
                tool.status,
                AgentSessionToolStatus::Running
                    | AgentSessionToolStatus::Pending
                    | AgentSessionToolStatus::Paused
            )
        })
        || snapshot
            .terminals
            .iter()
            .any(|terminal| terminal.exit_status.is_none())
        || snapshot.children.iter().any(|child| {
            child.foreground != AgentForegroundState::Idle || child.background_running == Some(true)
        })
    {
        return Err(talos_error::TalosError::new(
            talos_error::ErrorCode::ActiveTurnRunning,
            "Native Session runtime work must finish or be cancelled before replacing its binding",
        ));
    }
    Ok(())
}

#[cfg(test)]
#[path = "native_management_tests.rs"]
mod tests;
