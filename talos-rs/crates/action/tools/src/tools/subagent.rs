use std::sync::Arc;

use async_trait::async_trait;
use serde_json::Value;
use talos_error::{ErrorCode, TalosError, TalosResult};
use talos_types::talos::TalosContentItem;
use talos_types::{
    CollaborationToolResult, FollowUpSubagentRequest, FollowupTaskArguments,
    InterruptAgentArguments, InterruptSubagentRequest, ListAgentsArguments, ListSubagentsRequest,
    SendMessageArguments, SendSubagentMessageRequest, SpawnAgentArguments, SpawnSubagentRequest,
    WaitAgentArguments, WaitSubagentRequest,
};

use crate::output::serialize_tool_value;
use crate::spec::{ToolBehaviorFlags, ToolResultPolicy, ToolSource};
use crate::{decode_tool_input, json_schema_for, Tool, ToolContext, ToolOutputPayload};

const MAX_COLLABORATION_RESULT_BYTES: usize = 32 * 1024;
const COLLABORATION_RESULT_POLICY: ToolResultPolicy =
    ToolResultPolicy::inline(MAX_COLLABORATION_RESULT_BYTES, 40);

pub const SIDE_SEND_MESSAGE_DESCRIPTION: &str =
    "Report a user-approved message to your running direct parent using target {\"type\":\"parent\"}.";

#[derive(schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
#[allow(dead_code)]
struct ParentOnlySendMessageArguments {
    target: talos_types::RelativeAgentTarget,
    #[schemars(length(min = 1, max = 32768))]
    message: String,
}

static PARENT_SEND_MESSAGE_SCHEMA: std::sync::LazyLock<Value> =
    std::sync::LazyLock::new(json_schema_for::<ParentOnlySendMessageArguments>);

pub fn scope_send_message_definition_to_parent(
    definition: &mut talos_llm_provider::ToolDefinition,
) {
    if definition.name == "send_message" {
        definition.description = SIDE_SEND_MESSAGE_DESCRIPTION.to_string();
        definition.parameters = Some(PARENT_SEND_MESSAGE_SCHEMA.clone());
    }
}

/// Expose routing metadata only. Provider configuration can contain private request data.
pub(crate) fn describe_models(description: &mut String, models: Vec<talos_types::ModelInfo>) {
    let choices = models
        .into_iter()
        .map(|model| {
            serde_json::json!({
                "provider": model.provider,
                "id": model.model.id,
                "name": model.model.name,
                "efforts": model.selection_capabilities.reasoning_efforts,
            })
        })
        .collect::<Vec<_>>();
    description.push_str(" Configured models (provider, id, display name and allowed efforts): ");
    description.push_str(&Value::Array(choices).to_string());
}

macro_rules! define_collaboration_tool {
    (
        $struct_name:ident,
        name = $name:literal,
        description = $description:literal,
        args = $args:ty,
        flags = $flags:expr,
        |$input:ident, $caller:ident, $control:ident $(, $ctx:ident)?| $body:expr
    ) => {
        struct $struct_name;

        #[async_trait]
        impl Tool for $struct_name {
            fn name(&self) -> &str {
                $name
            }

            fn description(&self) -> &str {
                $description
            }

            fn parameters_schema(&self) -> Option<Value> {
                Some(json_schema_for::<$args>())
            }

            fn source(&self) -> ToolSource {
                ToolSource::Collaboration
            }

            fn behavior_flags(&self) -> ToolBehaviorFlags {
                $flags
            }

            fn result_policy(&self) -> ToolResultPolicy {
                COLLABORATION_RESULT_POLICY
            }

            async fn execute_payload(
                &self,
                input: Value,
                context: ToolContext,
            ) -> TalosResult<ToolOutputPayload> {
                let $input: $args = decode_tool_input(input, self.name())?;
                let $caller = context.trusted_caller(
                    ErrorCode::ToolExecutionFailed,
                    "subagent tool requires an active caller turn and agent",
                )?;
                let $control = control(&context)?;
                $(let $ctx = &context;)?
                $body
            }
        }
    };
}

define_collaboration_tool!(
    SpawnAgentTool,
    name = "spawn_agent",
    description = "Start one subagent for a bounded delegated task. Omit forkTurns or set it to none to start with only the task prompt. Set forkTurns to all to include the caller's committed conversation as reference context when the user requests it. Omit modelSelection to inherit the calling session's provider, model and reasoning effort. Only set it when the user explicitly requests a particular model or effort for this task. Use modelSelection.modelRef with the exact configured provider key and id. Set modelSelection.reasoningEffort only for a requested supported effort, otherwise omit it for the chosen model's default. If the requested model is missing or ambiguous, ask the user instead of substituting another model.",
    args = SpawnAgentArguments,
    flags = ToolBehaviorFlags::mutating(),
    |input, caller, control, context| {
        let result = control
            .spawn(SpawnSubagentRequest {
                caller,
                task_name: input.task_name,
                prompt: input.prompt,
                model_selection: input.model_selection,
                fork_turns: input.fork_turns.unwrap_or_default(),
                call_id: context.current_call_id().map(str::to_owned),
            })
            .await?;
        collaboration_payload(CollaborationToolResult::SpawnAgent(result))
    }
);

define_collaboration_tool!(
    SendMessageTool,
    name = "send_message",
    description = "Send a message to a running subagent you delegated to. As a subagent, use target {\"type\":\"parent\"} to report progress, blockers or questions to your running direct parent without ending your task. For an independent primary session, use the session tool with action send.",
    args = SendMessageArguments,
    flags = ToolBehaviorFlags::mutating(),
    |input, caller, control| {
        let result = control
            .send_message(SendSubagentMessageRequest {
                caller,
                target: input.target,
                message: input.message,
            })
            .await?;
        collaboration_payload(CollaborationToolResult::SendMessage(result))
    }
);

define_collaboration_tool!(
    WaitAgentTool,
    name = "wait_agent",
    description = "Wait until the selected subagent finishes, a subagent sends you a message, or the timeout expires. Check the returned status before assuming completion.",
    args = WaitAgentArguments,
    flags = ToolBehaviorFlags::read_only(),
    |input, caller, control| {
        let result = control
            .wait(WaitSubagentRequest {
                caller,
                target: input.target,
                timeout_ms: u64::from(input.timeout_ms),
            })
            .await?;
        collaboration_payload(CollaborationToolResult::WaitAgent(result))
    }
);

define_collaboration_tool!(
    InterruptAgentTool,
    name = "interrupt_agent",
    description = "Interrupt one running subagent.",
    args = InterruptAgentArguments,
    flags = ToolBehaviorFlags::destructive(),
    |input, caller, control| {
        match control
            .interrupt(InterruptSubagentRequest {
                caller,
                target: input.target,
            })
            .await
        {
            Ok(snapshot) => {
                collaboration_payload(CollaborationToolResult::InterruptAgent(snapshot))
            }
            Err(error) if error.is_code(ErrorCode::RunCleanupUnconfirmed) => {
                // The child still owns its cleanup. The parent's RPC task has returned.
                let value = serde_json::to_value(error.to_api_error()).map_err(|source| {
                    TalosError::internal_with_source(
                        "Could not encode the subagent interrupt error.",
                        source,
                    )
                })?;
                Ok(ToolOutputPayload::failure_with_content_items(
                    value.clone(),
                    vec![TalosContentItem::Json {
                        value: value.into(),
                    }],
                ))
            }
            Err(error) => Err(error),
        }
    }
);

define_collaboration_tool!(
    FollowupTaskTool,
    name = "followup_task",
    description = "Start a follow-up turn on one finished subagent.",
    args = FollowupTaskArguments,
    flags = ToolBehaviorFlags::mutating(),
    |input, caller, control| {
        let result = control
            .follow_up(FollowUpSubagentRequest {
                caller,
                target: input.target,
                prompt: input.prompt,
            })
            .await?;
        collaboration_payload(CollaborationToolResult::FollowupTask(result))
    }
);

define_collaboration_tool!(
    ListAgentsTool,
    name = "list_agents",
    description = "List the current Agent tree for this collaboration root.",
    args = ListAgentsArguments,
    flags = ToolBehaviorFlags::read_only(),
    |_input, caller, control| {
        let result = control.list(ListSubagentsRequest { caller }).await?;
        collaboration_payload(CollaborationToolResult::ListAgents(result))
    }
);

pub(crate) fn subagent_tools() -> Vec<Arc<dyn Tool>> {
    vec![
        Arc::new(SpawnAgentTool),
        Arc::new(SendMessageTool),
        Arc::new(WaitAgentTool),
        Arc::new(InterruptAgentTool),
        Arc::new(FollowupTaskTool),
        Arc::new(ListAgentsTool),
    ]
}

fn control(context: &ToolContext) -> TalosResult<Arc<dyn crate::AgentControl>> {
    context.agent_control().ok_or_else(|| {
        TalosError::new(
            ErrorCode::ToolExecutionFailed,
            "subagent control is not configured".to_string(),
        )
    })
}

fn collaboration_payload(result: CollaborationToolResult) -> TalosResult<ToolOutputPayload> {
    let structured_content = serialize_tool_value(&result, "serialize subagent tool result")?;
    let encoded = serde_json::to_vec(&structured_content).map_err(|err| {
        TalosError::new(
            ErrorCode::ToolExecutionFailed,
            format!("encode subagent tool result: {err}"),
        )
    })?;
    if encoded.len() > MAX_COLLABORATION_RESULT_BYTES {
        return Err(TalosError::new(
            ErrorCode::ToolExecutionFailed,
            format!("subagent tool result exceeds the {MAX_COLLABORATION_RESULT_BYTES} byte limit"),
        ));
    }
    Ok(ToolOutputPayload::success_with_content_items(
        structured_content,
        vec![TalosContentItem::SubagentResult { result }],
    ))
}

#[cfg(test)]
#[path = "subagent_tests.rs"]
mod tests;
