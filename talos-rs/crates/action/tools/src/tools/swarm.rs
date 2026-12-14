use std::sync::Arc;

use async_trait::async_trait;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{json, Map, Value};
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::{
    AgentCaller, SwarmAction, SwarmBoardPostKind, SwarmBoardPostOutcome, SwarmControlResult,
    SwarmEvidence, SwarmToolRequest,
};

use crate::{
    output_budget::bounded_json,
    spec::{ToolBehaviorFlags, ToolSource},
    swarm_control::{SwarmControl, BOARD_POST_TOOL_NAME, BOARD_READ_TOOL_NAME, SWARM_TOOL_NAME},
    Tool, ToolContext, ToolOutputPayload,
};

const RESULT_BYTES: usize = 32 * 1024;

macro_rules! collaboration_meta {
    ($name:ident, mutating) => {
        fn name(&self) -> &str {
            $name
        }
        fn source(&self) -> ToolSource {
            ToolSource::Collaboration
        }
        fn behavior_flags(&self) -> ToolBehaviorFlags {
            ToolBehaviorFlags::default()
        }
        output_budget!(RESULT_BYTES, preview_lines = 40, persist = false);
    };
    ($name:ident, read_only) => {
        fn name(&self) -> &str {
            $name
        }
        fn source(&self) -> ToolSource {
            ToolSource::Collaboration
        }
        fn behavior_flags(&self) -> ToolBehaviorFlags {
            ToolBehaviorFlags {
                read_only: true,
                concurrency_safe: true,
                ..ToolBehaviorFlags::default()
            }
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

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BoardPostArguments {
    #[serde(default)]
    recipients: Vec<String>,
    kind: SwarmBoardPostKind,
    #[serde(default)]
    outcome: Option<SwarmBoardPostOutcome>,
    #[serde(default)]
    reply_to_seq: Option<u64>,
    body: String,
    #[serde(default)]
    evidence: Option<SwarmEvidence>,
}

impl From<BoardPostArguments> for SwarmAction {
    fn from(args: BoardPostArguments) -> Self {
        Self::BoardPost {
            recipients: args.recipients,
            kind: args.kind,
            outcome: args.outcome,
            reply_to_seq: args.reply_to_seq,
            body: args.body,
            evidence: args.evidence,
        }
    }
}

#[derive(Debug, Clone, Deserialize, JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BoardReadArguments {
    after_seq: Option<u64>,
    before_seq: Option<u64>,
    limit: Option<u32>,
    sender: Option<String>,
    recipient: Option<String>,
}

impl From<BoardReadArguments> for SwarmAction {
    fn from(args: BoardReadArguments) -> Self {
        Self::BoardRead {
            after_seq: args.after_seq,
            before_seq: args.before_seq,
            limit: args.limit,
            sender: args.sender,
            recipient: args.recipient,
        }
    }
}

pub struct SwarmTool;

#[async_trait]
impl Tool for SwarmTool {
    collaboration_meta!(SWARM_TOOL_NAME, mutating);

    fn description(&self) -> &str {
        "Manage the current Swarm as Coordinator (`planPreview`, `add`, `status`, `model`, `land`, `kill`, `complete`). Publish `planPreview` before `add` and wait for user confirmation. Assign disjoint `ownedPaths` and `worktree` isolation to write members, pair writers with an independent `verifier`, `land` verified member worktrees before `kill`, and finish via `complete` with real check evidence."
    }

    fn parameters_schema(&self) -> Option<Value> {
        let mut schema = serde_json::to_value(schemars::schema_for!(SwarmAction)).ok()?;
        let management_variants: Vec<Value> = schema
            .get("oneOf")?
            .as_array()?
            .iter()
            .filter(|variant| {
                variant_tag(variant).is_some_and(|tag| !matches!(tag, "boardPost" | "boardRead"))
            })
            .cloned()
            .collect();
        let mut properties = Map::new();
        let mut types = Vec::new();
        for variant in &management_variants {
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
        object.insert("oneOf".into(), Value::Array(management_variants));
        object.insert("type".into(), json!("object"));
        object.insert("required".into(), json!(["type"]));
        object.insert("additionalProperties".into(), json!(false));
        object.insert("properties".into(), Value::Object(properties));
        Some(schema)
    }

    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        management_action(input).map(|_| ())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        execute_swarm_action(management_action(&input)?, &context).await
    }
}

pub struct BoardPostTool;

#[async_trait]
impl Tool for BoardPostTool {
    collaboration_meta!(BOARD_POST_TOOL_NAME, mutating);

    fn description(&self) -> &str {
        "Append a message to the shared Swarm board. Sender identity comes from the runtime invocation. Address only peers who should wake next in `recipients` (such as `@verifier`, `@integrator`, `@coordinator`, or `@all`), set `kind` and optional `outcome` (`done`, `approved`, `changesRequested`, `blocked`, `failed`), and attach check or commit `evidence` on handoffs and reviews."
    }

    fn parameters_schema(&self) -> Option<Value> {
        arguments_schema::<BoardPostArguments>()
    }

    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        decode_arguments::<BoardPostArguments>(input, self.name()).map(|_| ())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let args: BoardPostArguments = decode_arguments(&input, self.name())?;
        execute_swarm_action(args.into(), &context).await
    }
}

pub struct BoardReadTool;

#[async_trait]
impl Tool for BoardReadTool {
    collaboration_meta!(BOARD_READ_TOOL_NAME, read_only);

    fn description(&self) -> &str {
        "Read posts from the shared Swarm board using cursor pagination (`afterSeq`, `beforeSeq`, `limit`) and optional `sender` or `recipient` filters."
    }

    fn parameters_schema(&self) -> Option<Value> {
        arguments_schema::<BoardReadArguments>()
    }

    fn validate_input(&self, input: &Value) -> TalosResult<()> {
        decode_arguments::<BoardReadArguments>(input, self.name()).map(|_| ())
    }

    async fn execute_payload(
        &self,
        input: Value,
        context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        let args: BoardReadArguments = decode_arguments(&input, self.name())?;
        execute_swarm_action(args.into(), &context).await
    }
}

fn arguments_schema<T: JsonSchema>() -> Option<Value> {
    Some(serde_json::to_value(schemars::schema_for!(T)).expect("static Tool schema must serialize"))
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

fn management_action(input: &Value) -> TalosResult<SwarmAction> {
    let action: SwarmAction = decode_arguments(input, SWARM_TOOL_NAME)?;
    if matches!(
        action,
        SwarmAction::BoardPost { .. } | SwarmAction::BoardRead { .. }
    ) {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "Use board_post or board_read for Swarm board operations",
        ));
    }
    Ok(action)
}

async fn execute_swarm_action(
    action: SwarmAction,
    context: &ToolContext,
) -> TalosResult<ToolOutputPayload> {
    let caller = trusted_caller(context)?;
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

fn decode_arguments<T: serde::de::DeserializeOwned>(input: &Value, name: &str) -> TalosResult<T> {
    serde_json::from_value(input.clone()).map_err(|error| {
        TalosError::from_source(
            ErrorCode::InvalidRequest,
            format!("{name} arguments must match the tool schema; check required fields"),
            error,
        )
    })
}

fn trusted_caller(context: &ToolContext) -> TalosResult<AgentCaller> {
    let non_empty = |v: &str| (!v.trim().is_empty()).then(|| v.to_owned());
    let (Some(session_id), Some(turn_id), Some(agent_id)) = (
        non_empty(context.session_id()),
        context.turn_id().and_then(non_empty),
        context.agent_id().and_then(non_empty),
    ) else {
        return Err(TalosError::new(
            ErrorCode::ToolExecutionFailed,
            "Swarm tools require a trusted active Session, Turn and Agent",
        ));
    };
    Ok(AgentCaller {
        session_id,
        turn_id,
        agent_id,
    })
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
