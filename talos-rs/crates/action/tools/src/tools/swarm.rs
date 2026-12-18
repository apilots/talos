use std::sync::Arc;

use async_trait::async_trait;
use serde_json::{json, Map, Value};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    SwarmAction, SwarmBoardPostArgs, SwarmBoardReadArgs, SwarmControlResult, SwarmManagementAction,
    SwarmToolRequest,
};

use crate::{
    decode_tool_input, json_schema_for,
    output_budget::bounded_json,
    spec::{ToolBehaviorFlags, ToolSource},
    swarm_control::{SwarmControl, BOARD_POST_TOOL_NAME, BOARD_READ_TOOL_NAME, SWARM_TOOL_NAME},
    Tool, ToolContext, ToolOutputPayload,
};

const RESULT_BYTES: usize = 32 * 1024;

macro_rules! collaboration_meta {
    ($name:ident, $flags:expr) => {
        fn name(&self) -> &str {
            $name
        }
        fn source(&self) -> ToolSource {
            ToolSource::Collaboration
        }
        fn behavior_flags(&self) -> ToolBehaviorFlags {
            $flags
        }
        output_budget!(RESULT_BYTES, preview_lines = 40, persist = false);
    };
}

pub(crate) fn swarm_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(SwarmTool),
        Arc::new(BoardPostTool),
        Arc::new(BoardReadTool),
    ]
}

pub struct SwarmTool;

#[async_trait]
impl Tool for SwarmTool {
    collaboration_meta!(SWARM_TOOL_NAME, ToolBehaviorFlags::mutating());

    fn description(&self) -> &str {
        "Manage the current Swarm as Coordinator (`planPreview`, `add`, `status`, `model`, `land`, `kill`, `complete`). Publish `planPreview` before `add` and wait for user confirmation. Assign disjoint `ownedPaths` and `worktree` isolation to write members, pair writers with an independent `verifier`, `land` verified member worktrees before `kill`, and finish via `complete` with real check evidence."
    }

    fn parameters_schema(&self) -> Option<Value> {
        let mut schema = json_schema_for::<SwarmManagementAction>();
        let variants = schema.get("oneOf")?.as_array()?;
        let mut properties = Map::new();
        let mut types = Vec::new();
        for variant in variants {
            if let Some(tag) = variant_tag(variant) {
                types.push(Value::String(tag.to_owned()));
            }
            if let Some(variant_props) = variant.get("properties").and_then(Value::as_object) {
                for (key, value) in variant_props {
                    if key != "type" {
                        properties
                            .entry(key.clone())
                            .or_insert_with(|| value.clone());
                    }
                }
            }
        }
        properties.insert("type".into(), json!({"type": "string", "enum": types}));
        let object = schema.as_object_mut()?;
        object.insert("type".into(), json!("object"));
        object.insert("required".into(), json!(["type"]));
        object.insert("additionalProperties".into(), json!(false));
        object.insert("properties".into(), Value::Object(properties));
        Some(schema)
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let action: SwarmManagementAction = decode_tool_input(input, self.name())?;
        execute_swarm_action(action.into(), &context).await
    }
}

pub struct BoardPostTool;

#[async_trait]
impl Tool for BoardPostTool {
    collaboration_meta!(BOARD_POST_TOOL_NAME, ToolBehaviorFlags::mutating());

    fn description(&self) -> &str {
        "Append a message to the shared Swarm board. Sender identity comes from the runtime invocation. Address only peers who should wake next in `recipients` (such as `@verifier`, `@integrator`, `@coordinator`, or `@all`), set `kind` and optional `outcome` (`done`, `approved`, `changesRequested`, `blocked`, `failed`), and attach check or commit `evidence` on handoffs and reviews."
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_for::<SwarmBoardPostArgs>())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let args: SwarmBoardPostArgs = decode_tool_input(input, self.name())?;
        execute_swarm_action(args.into(), &context).await
    }
}

pub struct BoardReadTool;

#[async_trait]
impl Tool for BoardReadTool {
    collaboration_meta!(
        BOARD_READ_TOOL_NAME,
        ToolBehaviorFlags::read_only_parallel()
    );

    fn description(&self) -> &str {
        "Read posts from the shared Swarm board using cursor pagination (`afterSeq`, `beforeSeq`, `limit`) and optional `sender` or `recipient` filters."
    }

    fn parameters_schema(&self) -> Option<Value> {
        Some(json_schema_for::<SwarmBoardReadArgs>())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let args: SwarmBoardReadArgs = decode_tool_input(input, self.name())?;
        execute_swarm_action(args.into(), &context).await
    }
}

fn variant_tag(variant: &Value) -> Option<&str> {
    variant
        .get("properties")?
        .get("type")?
        .get("enum")?
        .as_array()?
        .first()?
        .as_str()
}

async fn execute_swarm_action(
    action: SwarmAction,
    context: &ToolContext,
) -> TalosResult<ToolOutputPayload> {
    let caller = context.trusted_caller(
        ErrorCode::ToolExecutionFailed,
        "Swarm tools require a trusted active Session, Turn and Agent",
    )?;
    let call_id = context
        .current_call_id()
        .filter(|value| !value.trim().is_empty())
        .map(str::to_owned)
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::ToolExecutionFailed,
                "Swarm tools require a trusted Tool call identity",
            )
        })?;
    let control: Arc<dyn SwarmControl> = context.swarm_control().ok_or_else(|| {
        TalosError::new(
            ErrorCode::ToolExecutionFailed,
            "Swarm control is unavailable",
        )
    })?;
    let result = control
        .execute(SwarmToolRequest {
            caller,
            call_id,
            action,
        })
        .await?;
    swarm_payload(result)
}

fn swarm_payload(result: SwarmControlResult) -> TalosResult<ToolOutputPayload> {
    let payload = ToolOutputPayload::success_json(&result, "encode Swarm result")?;
    if payload
        .structured_content()
        .is_some_and(|value| value.to_string().len() <= RESULT_BYTES)
    {
        return Ok(payload);
    }
    let raw = serde_json::to_value(&result).map_err(|error| {
        TalosError::from_source(ErrorCode::ToolExecutionFailed, "encode Swarm result", error)
    })?;
    let mut view = json!({
        "operation": raw.get("operation").cloned().unwrap_or(Value::Null),
        "result": null,
        "truncated": true,
        "notice": "This Swarm view is shortened; narrow board_read with afterSeq, beforeSeq, or limit."
    });
    let budget = RESULT_BYTES
        .checked_sub(view.to_string().len())
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::ToolExecutionFailed,
                "Swarm envelope exceeds budget",
            )
        })?;
    let body = raw.get("result").cloned().unwrap_or(Value::Null);
    view["result"] = serde_json::from_str(&bounded_json(body, budget)).map_err(|error| {
        TalosError::internal_with_source("Bounded Swarm result could not be decoded.", error)
    })?;
    ToolOutputPayload::success_json(&view, "encode bounded Swarm result")
}

#[cfg(test)]
#[path = "swarm_tests.rs"]
mod tests;
