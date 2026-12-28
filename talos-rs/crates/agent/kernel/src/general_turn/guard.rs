use super::*;
use serde_json::{Map, Value};

const FORCED_FINALIZATION_INSTRUCTION: &str = r#"Tool investigation must stop now.

You are in the final-answer phase. No more information can be requested. Produce the best user-visible final answer using only verified observations, tool results, and explicit failures already present in the conversation.

Response contract:
- Do not call tools, request tools, describe a planned tool call, or emit any tool-call syntax.
- Do not output JSON/function-call/XML/tool tags/placeholders.
- Put the complete answer in the assistant response body, not only in private reasoning or thinking.
- Start directly with the answer; do not say you will analyze, inspect, continue, or call tools.
- If the user requested an exact phrase, marker, or acknowledgement token, output that exact text without paraphrase or extra explanation.
- If a previous visible assistant response already satisfies an exact-output request, repeat that response exactly.
- If evidence is incomplete, state the limitation briefly and still summarize what is known."#;
const SALVAGE_FINALIZATION_INSTRUCTION: &str = r#"The previous finalization attempt did not produce a usable user-visible final answer.

Produce a concise final answer now using only verified observations, tool results, and explicit failures already in the conversation.

Response contract:
- Do not call tools or emit tool-call syntax of any form.
- Do not place the answer only in private reasoning/thinking; write it in the assistant response body.
- Do not answer with a planning sentence such as "I will analyze..." or "I will continue...".
- Preserve exact requested phrases, markers, or acknowledgement tokens without paraphrase.
- If tool evidence is incomplete, say what is incomplete and give the best next step."#;
pub(super) const FALLBACK_SALVAGE_RESPONSE: &str = "I could not produce a full final answer after tool execution. Based on the available tool results, at least one required step failed or returned insufficient evidence. Review the tool errors and continue with a narrower follow-up step.";

pub(crate) fn is_read_only_tool_name(tool_name: &str) -> bool {
    matches!(
        tool_name,
        "read"
            | "Read"
            | "Glob"
            | "Grep"
            | "MemorySearch"
            | "MemoryGet"
            | "WebSearch"
            | "WebFetch"
            | "ListMcpResources"
            | "ListMcpResourceTemplates"
            | "ReadMcpResource"
            | "web_search"
            | "web_fetch"
    )
}

pub(crate) fn is_read_only_tool_round(step: &GeneralTurnStepResult) -> bool {
    !step.tool_calls.is_empty()
        && step
            .tool_calls
            .iter()
            .all(|call| is_read_only_tool_name(&call.name))
}

pub(crate) fn record_tool_round(guard: &mut ToolLoopGuardState, step: &GeneralTurnStepResult) {
    if !is_read_only_tool_round(step) {
        guard.last_read_only_round = None;
        guard.consecutive_equivalent_read_only_rounds = 0;
        return;
    }

    let fingerprint = fingerprint_read_only_round(step);
    if guard.last_read_only_round.as_ref() == Some(&fingerprint) {
        guard.consecutive_equivalent_read_only_rounds = guard
            .consecutive_equivalent_read_only_rounds
            .saturating_add(1);
    } else {
        guard.last_read_only_round = Some(fingerprint);
        guard.consecutive_equivalent_read_only_rounds = 0;
    }
}

impl ToolLoopGuardState {
    pub(super) fn forced_finalization(&self) -> Option<ForcedFinalizationCause> {
        (self.consecutive_equivalent_read_only_rounds >= 2)
            .then_some(ForcedFinalizationCause::RepeatedReadOnlyInvestigation)
    }
}

pub(crate) fn should_force_finalization_for_empty_response(
    prior_tool_call_count: usize,
    step: &GeneralTurnStepResult,
) -> bool {
    prior_tool_call_count > 0
        && matches!(step.disposition, GeneralTurnStepDisposition::FinalResponse)
        && step.text.trim().is_empty()
}

pub(super) fn finalization_instruction(cause: &ForcedFinalizationCause) -> ChatMessage {
    let instruction = match cause {
        ForcedFinalizationCause::RepeatedReadOnlyInvestigation =>
            format!("{FORCED_FINALIZATION_INSTRUCTION}\nReason: the model repeated an equivalent read-only investigation."),
        ForcedFinalizationCause::EmptyFinalResponseAfterTools =>
            format!("{FORCED_FINALIZATION_INSTRUCTION}\nReason: the model returned an empty final response after using tools."),
        ForcedFinalizationCause::EmptySummary =>
            format!("{FORCED_FINALIZATION_INSTRUCTION}\n{SALVAGE_FINALIZATION_INSTRUCTION}"),
    };
    ChatMessage::user(instruction).with_input_origin(RUNTIME_ORIGIN)
}

pub(super) fn finalization_request(
    mut messages: Vec<ChatMessage>,
    model: String,
    stream_tx: Option<mpsc::Sender<AgentKernelEvent>>,
    round: u32,
    instruction: ChatMessage,
    trajectory: Option<Arc<dyn crate::trajectory::KernelTrajectoryRecorder>>,
) -> GeneralTurnStepRequest {
    messages.push(instruction);
    GeneralTurnStepRequest {
        trajectory,
        round,
        call_mode: KernelModelCallMode::Finalization,
        model,
        max_tokens: None,
        messages,
        tool_definitions: Vec::new(),
        parallel_tool_calls: false,
        reasoning_effort: None,
        speed: Default::default(),
        pre_final_execution_summary: None,
        stream_tx,
        streaming_tool_execution: None,
    }
}

fn fingerprint_read_only_round(step: &GeneralTurnStepResult) -> ReadOnlyRoundFingerprint {
    ReadOnlyRoundFingerprint {
        calls: step
            .tool_calls
            .iter()
            .map(|call| ToolCallFingerprint {
                tool_name: call.name.clone(),
                canonical_arguments: canonical_read_only_arguments(&call.name, &call.arguments),
            })
            .collect(),
    }
}

fn canonical_read_only_arguments(tool_name: &str, value: &Value) -> String {
    canonical_json_string(&canonicalize_read_only_arguments(tool_name, value))
}

fn canonical_json_string(value: &Value) -> String {
    canonicalize_value(value).to_string()
}

fn canonicalize_read_only_arguments(tool_name: &str, value: &Value) -> Value {
    let mut normalized = canonicalize_value(value);
    let Value::Object(map) = &mut normalized else {
        return normalized;
    };

    match tool_name {
        "Grep" | "grep" => {
            map.remove("limit");
        }
        "Glob" | "glob" => {
            map.remove("limit");
            map.remove("offset");
        }
        _ => {}
    }

    Value::Object(map.clone())
}

fn canonicalize_value(value: &Value) -> Value {
    match value {
        Value::Array(items) => Value::Array(items.iter().map(canonicalize_value).collect()),
        Value::Object(map) => {
            let mut sorted = std::collections::BTreeMap::new();
            for (key, value) in map {
                sorted.insert(key.clone(), canonicalize_value(value));
            }
            let mut normalized = Map::new();
            for (key, value) in sorted {
                normalized.insert(key, value);
            }
            Value::Object(normalized)
        }
        _ => value.clone(),
    }
}

#[cfg(test)]
#[path = "guard_tests.rs"]
mod tests;
