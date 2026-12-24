//! Explicit model operations over the trusted current Session's runtime.
use crate::spec::ToolBehaviorFlags;
use crate::{json_schema_for, Tool, ToolContext, ToolOutputPayload, ToolParallelism};
use async_trait::async_trait;
use futures_util::StreamExt;
use serde_json::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{WorktreeAction, WorktreeRequest, WorktreeUpdate};

pub struct WorktreeTool;

#[async_trait]
impl Tool for WorktreeTool {
    fn name(&self) -> &str {
        "worktree"
    }
    fn description(&self) -> &str {
        "List, create, bind or remove Git worktrees in this environment. When the user asks to develop in a worktree, use this tool before editing. For create, infer the optional branchName from the user's request as a short English kebab-case slug (e.g. fix-session-timeout). Never ask for a name. The runtime determines the directory and adds the talos/ prefix. Create allocates a branch and checkout and binds this Session. List shows occupied checkouts. Bind refuses another Session's checkout even when idle. Remove refuses occupied or dirty checkouts and preserves the branch unless deleteBranch is explicit. Session identity comes from the current invocation."
    }
    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_for::<WorktreeAction>())
    }
    fn visibility(&self) -> crate::spec::ToolVisibility {
        crate::spec::ToolVisibility::Deferred
    }
    fn parallelism(&self) -> ToolParallelism {
        ToolParallelism::SerialOnly
    }
    fn behavior_flags(&self) -> ToolBehaviorFlags {
        ToolBehaviorFlags::default()
    }
    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        action(input.clone()).map(|_| ())
    }
    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let caller = context.trusted_caller(
            ErrorCode::PermissionDenied,
            "Worktree operations require a trusted execution invocation.",
        )?;
        let request = WorktreeRequest {
            turn_text: vec![],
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
            "Worktree operation ended before its result.",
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
        "Worktree operations require a trusted execution invocation.",
    )
}
