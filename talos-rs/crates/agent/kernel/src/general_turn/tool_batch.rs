use super::*;
use crate::execution::ReplayDynamicToolResult;
use crate::ToolExecutionOutput;
use talos_tools::{output_budget::model_payload_from_envelope, ToolResultEnvelope};
use talos_types::{DynamicToolResultParams, UserActionParams};

pub(crate) fn parse_retrieved_memory_items(
    tool_name: &str,
    payload: &Value,
) -> TalosResult<Vec<talos_types::MemoryInfo>> {
    match tool_name {
        "MemorySearch" | "memory_search" => Ok(Vec::new()),
        "MemoryGet" | "memory_get" => {
            match serde_json::from_value::<MemoryGetResponse>(payload.clone()) {
                Ok(response) if !response.memory.body.trim().is_empty() => {
                    Ok(vec![response.memory])
                }
                Ok(_) => Ok(Vec::new()),
                Err(error) => Err(TalosError::internal_with_source("parse MemoryGet result during context rebuild; technical details were withheld.", error)),
            }
        }
        _ => Ok(Vec::new()),
    }
}

pub(super) fn take_new_retrieved_memories(
    existing: &[talos_types::MemoryInfo],
    candidates: &[talos_types::MemoryInfo],
    max_items: usize,
) -> Vec<talos_types::MemoryInfo> {
    if candidates.is_empty() || existing.len() >= max_items || max_items == 0 {
        return Vec::new();
    }

    let mut accepted = Vec::new();
    for candidate in candidates {
        if existing.len() + accepted.len() >= max_items
            || existing
                .iter()
                .chain(accepted.iter())
                .any(|item| item.memory_id == candidate.memory_id)
        {
            continue;
        }
        accepted.push(candidate.clone());
    }
    accepted
}

struct ReducedToolExecutionOutput {
    content_items: Vec<TalosContentItem>,
    is_error: bool,
    envelope: ToolResultEnvelope,
}

fn reduce_tool_execution_output(output: &ToolExecutionOutput) -> ReducedToolExecutionOutput {
    let envelope = output.outcome.envelope();
    let (content_items, is_error) = match output.outcome.payload() {
        Some(payload) if payload.validate_canonical_result().is_err() => (
            vec![TalosContentItem::Text {
                text: "canonical tool result requires content_items".to_string(),
            }],
            true,
        ),
        Some(payload) => (envelope.content_items.clone(), payload.is_error()),
        None => (Vec::new(), true),
    };
    ReducedToolExecutionOutput {
        content_items,
        is_error,
        envelope,
    }
}

pub(crate) async fn emit_tool_result_stream_event(
    stream_tx: Option<&mpsc::Sender<AgentKernelEvent>>,
    output: &ToolExecutionOutput,
) {
    if matches!(output.outcome, ToolDispatchOutcome::Pending { .. }) {
        return;
    }

    let reduced = reduce_tool_execution_output(output);
    emit_stream_event(
        stream_tx,
        AgentKernelEventPayload::ToolResult(ToolResultStreamData {
            metrics: output.metrics,
            call_id: output.call_id.clone(),
            tool_name: output.tool_name.clone(),
            content: reduced.content_items,
            is_error: reduced.is_error,
        }),
    )
    .await;
}

#[cfg(test)]
pub(crate) fn collect_general_turn_tool_batch(
    outputs: Vec<ToolExecutionOutput>,
) -> TalosResult<GeneralTurnToolBatch> {
    collect_general_turn_tool_batch_for_calls(outputs, &[])
}

pub(crate) fn collect_general_turn_tool_batch_for_calls(
    outputs: Vec<ToolExecutionOutput>,
    calls: &[FunctionCall],
) -> TalosResult<GeneralTurnToolBatch> {
    collect_bounded_tool_batch(
        outputs,
        calls,
        talos_tools::output_budget::MAX_MODEL_TOOL_BYTES,
    )
}

pub(crate) fn action_params(
    output: &ToolExecutionOutput,
    pending: &ToolPending,
) -> (UserActionParams, Option<String>) {
    let params = match pending {
        ToolPending::Dynamic { .. } => {
            UserActionParams::DynamicToolResult(DynamicToolResultParams {
                tool_name: output.tool_name.clone(),
            })
        }
        ToolPending::Question { params } => UserActionParams::Question(params.clone()),
        ToolPending::Form { params } => UserActionParams::Form(params.clone()),
        ToolPending::SandboxApproval { params, .. } => {
            UserActionParams::SandboxApproval(params.clone())
        }
    };
    let sandbox_request_fingerprint = match pending {
        ToolPending::SandboxApproval {
            request_fingerprint,
            ..
        } => Some(request_fingerprint.clone()),
        ToolPending::Dynamic { .. } | ToolPending::Question { .. } | ToolPending::Form { .. } => {
            None
        }
    };
    (params, sandbox_request_fingerprint)
}

fn collect_bounded_tool_batch(
    outputs: Vec<ToolExecutionOutput>,
    calls: &[FunctionCall],
    max_output_bytes: usize,
) -> TalosResult<GeneralTurnToolBatch> {
    if max_output_bytes < 64 {
        return Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "Tool result budget cannot fit the minimum model result.",
        ));
    }
    let started_call_ids = outputs
        .iter()
        .map(|output| output.call_id.as_str())
        .collect::<std::collections::HashSet<_>>();
    let deferred_tool_calls = calls
        .iter()
        .filter(|call| !started_call_ids.contains(call.id.as_str()))
        .cloned()
        .collect::<Vec<_>>();
    let mut output_items = Vec::new();
    let mut tool_messages = Vec::new();
    let mut pending_user_action = None;
    let mut logs = Vec::new();

    for output in outputs {
        let reduced = reduce_tool_execution_output(&output);
        if let ToolDispatchOutcome::Pending { pending, .. } = &output.outcome {
            let (params, sandbox_request_fingerprint) = action_params(&output, pending);
            let action = PendingUserActionRequest {
                action_id: output
                    .action_id
                    .clone()
                    .unwrap_or_else(crate::tool_execution::new_action_id),
                tool_name: output.tool_name.clone(),
                call_id: output.call_id.clone(),
                arguments: output.arguments.clone(),
                params: Some(params),
                sandbox_request_fingerprint,
                deferred_tool_calls: deferred_tool_calls.clone(),
                deferred_inputs: Vec::new(),
            };
            if pending_user_action.replace(action).is_some() {
                return Err(TalosError::internal(
                    "tool batch produced multiple pending user actions",
                ));
            }
            continue;
        }

        output_items.push(KernelRunItem::ToolResult {
            metrics: output.metrics,
            call_id: output.call_id.clone(),
            tool_name: output.tool_name.clone(),
            content: reduced.content_items.clone(),
            is_error: reduced.is_error,
        });
        // Continuity needs bounded evidence, never the complete argument payload.
        let evidence = |value: &Value| {
            value
                .as_str()
                .filter(|text| text.len() <= 4096)
                .map(String::from)
        };
        logs.push(ToolResultLog {
            path: ["file_path", "dir_path", "path"]
                .into_iter()
                .find_map(|key| output.arguments.get(key).and_then(evidence)),
            grep_pattern: match output.tool_name.as_str() {
                "Grep" | "grep" => output.arguments.get("pattern").and_then(evidence),
                _ => None,
            },
            tool: output.tool_name.clone(),
            is_error: reduced.is_error,
        });
        let mut message = ChatMessage::tool(
            output.call_id,
            output.tool_name.clone(),
            build_model_tool_result_text(&reduced, max_output_bytes),
        )
        .with_input_origin(talos_llm_provider::MessageInputOrigin {
            kind: talos_llm_provider::MessageInputKind::Context,
            source: talos_llm_provider::MessageInputSource::Runtime,
        });
        message.image_file_ids = reduced
            .content_items
            .iter()
            .filter_map(|item| match item {
                TalosContentItem::Image { file_id, .. } => Some(file_id.clone()),
                _ => None,
            })
            .collect();
        tool_messages.push(message);
    }

    Ok(GeneralTurnToolBatch {
        output_items,
        tool_messages,
        pending_user_action,
        logs,
    })
}

fn build_model_tool_result_text(
    reduced: &ReducedToolExecutionOutput,
    max_output_bytes: usize,
) -> String {
    let mut value = model_payload_from_envelope(&reduced.envelope);
    if reduced.is_error {
        value = serde_json::json!({
            "ok": false,
            "error": reduced.envelope.error,
            "result": value,
        });
    }
    talos_tools::output_budget::bounded_json(
        value,
        max_output_bytes.min(talos_tools::output_budget::MAX_MODEL_TOOL_BYTES),
    )
}

#[allow(clippy::too_many_arguments)]
pub async fn execute_general_turn_tool_batch(
    prepared: &PreparedGeneralTurn,
    browser_uploads: Vec<talos_types::ToolInputFile>,
    execution_mode: crate::ToolExecutionMode,
    tool_registry: Arc<dyn ToolExecutorPort>,
    kernel_config: Arc<AgentKernelConfig>,
    user_id: &str,
    tool_calls: &[FunctionCall],
    replay_dynamic_tool_results: std::collections::HashMap<String, ReplayDynamicToolResult>,
    user_action_responses: std::collections::HashMap<String, talos_types::UserActionResponse>,
    unavailable_tools: std::collections::BTreeSet<String>,
    sandbox_approval_fingerprints: std::collections::HashMap<String, String>,
    command_risk_assessor: Arc<dyn talos_tools::CommandRiskAssessor>,
    stream_tx: Option<&mpsc::Sender<AgentKernelEvent>>,
) -> TalosResult<GeneralTurnToolBatch> {
    let execution_context = ToolExecutionContext {
        registration: prepared.registration.clone(),
        browser_uploads,
        session_id: prepared.session_id.clone(),
        turn_id: prepared.invocation_id.clone(),
        provider_kind: prepared.provider_kind,
        bound_agent_id: prepared.bound_agent_id.clone(),
        workspace_id: prepared.workspace_id.clone(),
        user_id: user_id.to_string(),
        project_root: prepared.project_root.clone(),
        kernel_config,
        dynamic_tool_results: replay_dynamic_tool_results,
        user_action_responses,
        unavailable_tools,
        sandbox_approval_fingerprints,
        command_risk_assessor: Some(command_risk_assessor),
        run_tasks: prepared.run_tasks.clone(),
    };
    let inputs = tool_calls
        .iter()
        .map(|call| ToolExecutionInput {
            call_id: call.id.clone(),
            tool_name: call.name.clone(),
            arguments: call.arguments.clone(),
        })
        .collect::<Vec<_>>();
    let outputs = execution_mode
        .execute(
            &execution_context,
            tool_registry,
            &inputs,
            stream_tx.cloned(),
        )
        .await?;

    collect_bounded_tool_batch(
        outputs,
        tool_calls,
        execution_context.kernel_config.tool_result_max_bytes,
    )
}

pub fn apply_general_turn_tool_batch(
    state: &mut GeneralTurnLoopState,
    batch: &GeneralTurnToolBatch,
    _kernel_config: &AgentKernelConfig,
) {
    state
        .context
        .entries
        .extend(batch.tool_messages.iter().cloned().map(Entry::from));
    state.output_items.extend(batch.output_items.clone());
    state.context.tool_result_log.extend(batch.logs.clone());
    state.pending_user_action = batch.pending_user_action.clone();
}

#[cfg(test)]
#[path = "tool_batch_tests.rs"]
mod tests;
