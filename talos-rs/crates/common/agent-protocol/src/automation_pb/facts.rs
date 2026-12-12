use super::{invalid, required};
use talos_error::TalosResult;
use talos_types::{SessionAutomationSnapshot, SessionGoal, SessionLoop};

pub(crate) fn validate_snapshot(value: &SessionAutomationSnapshot) -> TalosResult<()> {
    required(&value.session_id)?;
    if value
        .goal
        .as_ref()
        .is_some_and(|goal| goal.session_id != value.session_id)
        || value
            .loops
            .iter()
            .any(|task| task.session_id != value.session_id)
    {
        return Err(invalid());
    }
    Ok(())
}

pub(crate) fn validate_goal(value: &SessionGoal) -> TalosResult<()> {
    required(&value.id)?;
    required(&value.session_id)?;
    if let Some(turn) = &value.latest_turn_id {
        required(turn)?;
    }
    Ok(())
}

pub(crate) fn validate_loop(value: &SessionLoop) -> TalosResult<()> {
    required(&value.id)?;
    required(&value.session_id)?;
    if let Some(turn) = &value.latest_turn_id {
        required(turn)?;
    }
    Ok(())
}
