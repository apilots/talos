use super::*;
use crate::sqlite_helpers::StorageRowExt;
use talos_types::{GoalPauseReason, LoopSchedule, LoopStopReason};
#[derive(Clone, Copy)]
pub(super) enum Write {
    Insert,
    Update,
}
const MSG: &str = "Invalid stored automation record.";
pub(super) fn goal_from_row(r: &Row) -> TalosResult<SessionGoal> {
    Ok(SessionGoal {
        id: r.req_str("id", MSG)?,
        session_id: r.req_str("session_id", MSG)?,
        objective: r.req_str("objective", MSG)?,
        objective_revision: r.req_u64("objective_revision", MSG)?,
        status: r.enum_col("status", "automation goal status")?,
        pause_reason: r.opt_enum_col::<GoalPauseReason>("pause_reason", "goal pause reason")?,
        reason: r.get_string("reason"),
        token_budget: r.get_i64("token_budget").map(|v| v as u64),
        tokens_used: r.req_u64("tokens_used", MSG)?,
        latest_turn_id: r.get_string("latest_turn_id"),
        completion_evidence: r.get_string("completion_evidence"),
        created_at: r.req_i64("created_at", MSG)?,
        updated_at: r.req_i64("updated_at", MSG)?,
    })
}
pub(super) fn loop_from_row(r: &Row) -> TalosResult<SessionLoop> {
    Ok(SessionLoop {
        id: r.req_str("id", MSG)?,
        session_id: r.req_str("session_id", MSG)?,
        prompt: r.req_str("prompt", MSG)?,
        schedule: match r.req_str("schedule_type", MSG)?.as_str() {
            "fixedInterval" => LoopSchedule::FixedInterval {
                minutes: r
                    .req_u64("minutes", MSG)?
                    .try_into()
                    .map_err(|_| conflict())?,
            },
            "modelDecided" => LoopSchedule::ModelDecided {},
            _ => return Err(conflict()),
        },
        config_revision: r.req_u64("config_revision", MSG)?,
        status: r.enum_col("status", "automation loop status")?,
        stop_reason: r.opt_enum_col::<LoopStopReason>("stop_reason", "loop stop reason")?,
        reason: r.get_string("reason"),
        next_due_at: r.get_i64("next_due_at"),
        latest_turn_id: r.get_string("latest_turn_id"),
        created_at: r.req_i64("created_at", MSG)?,
        updated_at: r.req_i64("updated_at", MSG)?,
    })
}
pub(super) async fn write_goal(
    tx: &mut dyn StorageTransaction,
    goal: &SessionGoal,
    mode: Write,
) -> TalosResult<()> {
    let fields = [
        ("id", "id"),
        ("session_id", "sessionId"),
        ("objective", "objective"),
        ("objective_revision", "objectiveRevision"),
        ("status", "status"),
        ("pause_reason", "pauseReason"),
        ("reason", "reason"),
        ("token_budget", "tokenBudget"),
        ("tokens_used", "tokensUsed"),
        ("latest_turn_id", "latestTurnId"),
        ("completion_evidence", "completionEvidence"),
        ("created_at", "createdAt"),
        ("updated_at", "updatedAt"),
    ];
    write(
        tx,
        "session_goals",
        &goal.id,
        &encode_json(goal, "automation data")?,
        &fields,
        mode,
    )
    .await
}
pub(super) async fn write_loop(
    tx: &mut dyn StorageTransaction,
    task: &SessionLoop,
    mode: Write,
) -> TalosResult<()> {
    let fields = [
        ("id", "id"),
        ("session_id", "sessionId"),
        ("prompt", "prompt"),
        ("schedule_type", "schedule.type"),
        ("minutes", "schedule.minutes"),
        ("config_revision", "configRevision"),
        ("status", "status"),
        ("stop_reason", "stopReason"),
        ("reason", "reason"),
        ("next_due_at", "nextDueAt"),
        ("latest_turn_id", "latestTurnId"),
        ("created_at", "createdAt"),
        ("updated_at", "updatedAt"),
    ];
    write(
        tx,
        "session_loops",
        &task.id,
        &encode_json(task, "automation data")?,
        &fields,
        mode,
    )
    .await
}
async fn write(
    tx: &mut dyn StorageTransaction,
    table: &str,
    id: &str,
    raw: &str,
    fields: &[(&str, &str)],
    mode: Write,
) -> TalosResult<()> {
    let sql = match mode {
        Write::Insert => format!(
            "INSERT INTO {table} ({}) SELECT {} FROM (SELECT ? AS data)",
            fields.iter().map(|(c, _)| *c).collect::<Vec<_>>().join(","),
            fields
                .iter()
                .map(|(_, p)| format!("json_extract(data,'$.{p}')"))
                .collect::<Vec<_>>()
                .join(",")
        ),
        Write::Update => format!(
            "UPDATE {table} SET {} WHERE id=?",
            fields
                .iter()
                .map(|(c, p)| format!("{c}=json_extract(?,'$.{p}')"))
                .collect::<Vec<_>>()
                .join(",")
        ),
    };
    let mut parameters = match mode {
        Write::Insert => vec![raw],
        Write::Update => vec![raw; fields.len()],
    };
    if matches!(mode, Write::Update) {
        parameters.push(id);
    }
    if tx.execute(&sql, &parameters).await? != 1 {
        return Err(conflict());
    }
    Ok(())
}
