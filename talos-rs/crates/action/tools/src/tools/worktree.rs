//! Explicit model operations over the trusted current Session's Worker.
use crate::spec::ToolBehaviorFlags;
use crate::{Tool, ToolContext, ToolOutputPayload, ToolParallelism};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{AgentCaller, WorktreeAction, WorktreeRequest, WorktreeUpdate};

pub struct WorktreeTool;

#[async_trait]
impl Tool for WorktreeTool {
    fn name(&self) -> &str {
        "worktree"
    }
    fn description(&self) -> &str {
        "List, create, bind or remove Git worktrees on this Worker. When the user asks to develop in a worktree, use this tool before editing. Create allocates a branch and checkout and binds this Session. List shows occupied checkouts. Bind refuses another Session's checkout even when idle. Remove refuses occupied or dirty checkouts and preserves the branch unless deleteBranch is explicit. Session identity comes from the current invocation."
    }
    fn parameters_schema(&self) -> Option<Value> {
        serde_json::to_value(schemars::schema_for!(WorktreeAction)).ok()
    }
    fn visibility(&self) -> crate::spec::ToolVisibility {
        crate::spec::ToolVisibility::Deferred
    }
    fn parallelism(&self) -> ToolParallelism {
        ToolParallelism::SerialOnly
    }
    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags {
            read_only: false,
            destructive: false,
            concurrency_safe: false,
            requires_user_interaction: false,
        }
    }
    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        action(input.clone()).map(|_| ())
    }
    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let caller = AgentCaller {
            session_id: context.session_id().to_owned(),
            turn_id: context.turn_id().ok_or_else(unavailable)?.to_owned(),
            agent_id: context.agent_id().ok_or_else(unavailable)?.to_owned(),
        };
        let request = WorktreeRequest {
            session_id: caller.session_id.clone(),
            operation_id: context
                .current_call_id()
                .ok_or_else(unavailable)?
                .to_owned(),
            directory: context.project_root(),
            caller: Some(caller),
            command: action(input)?.into(),
        };
        let control = context.worktree_control().ok_or_else(unavailable)?;
        let mut updates = control.execute(context.user_id().into(), request);
        while let Some(update) = updates.next().await {
            match update? {
                WorktreeUpdate::Notice(notice) => {
                    if let talos_types::GitPlacementStatus::Failed { error } = notice.status {
                        return Err(error.into());
                    }
                    context.emit_progress(
                        crate::ToolProgressKind::Status,
                        match notice.status {
                            talos_types::GitPlacementStatus::Started => {
                                "Applying worktree operation."
                            }
                            talos_types::GitPlacementStatus::Succeeded { .. } => {
                                "Worktree operation completed."
                            }
                            talos_types::GitPlacementStatus::Failed { .. } => unreachable!(),
                        },
                    );
                }
                WorktreeUpdate::Completed(result) => {
                    return ToolOutputPayload::success_json(&result, "encode worktree result")
                }
            }
        }
        Err(TalosError::new(
            ErrorCode::ServiceUnavailable,
            "Worker worktree operation ended before its result.",
        ))
    }
}
fn action(input: Value) -> TalosResult<WorktreeAction> {
    serde_json::from_value(input).map_err(|error| {
        TalosError::from_source(ErrorCode::InvalidRequest, "Invalid worktree action.", error)
    })
}
fn unavailable() -> TalosError {
    TalosError::new(
        ErrorCode::PermissionDenied,
        "Worktree operations require a trusted Worker invocation.",
    )
}
