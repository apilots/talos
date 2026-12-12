//! Projection renderers for the render runtime.

pub(crate) mod history;
pub(crate) mod live;
pub(crate) mod ratatui;
mod subagent_projection;
pub(crate) mod timeline;
pub(crate) mod tool_copy;
pub(crate) mod tool_projection;

use talos_sdk::AgentToolCallArguments;

pub(crate) fn user_input_display(text: &str, file_ids: &[String]) -> String {
    match (text.trim().is_empty(), file_ids.len()) {
        (_, 0) => text.to_string(),
        (true, count) => format!("[{count} attachment(s)]"),
        (false, count) => format!("{text}\n[{count} attachment(s)]"),
    }
}

pub(crate) fn tool_arguments_text(arguments: &AgentToolCallArguments) -> String {
    match arguments {
        AgentToolCallArguments::Streaming { json_fragment } => json_fragment.clone(),
        AgentToolCallArguments::Complete { value } => serde_json::to_string(value)
            .unwrap_or_else(|error| format!("<invalid tool arguments: {error}>")),
    }
}

pub(crate) fn context_compaction_notice(message: Option<&str>) -> &str {
    message.unwrap_or("Context compaction completed")
}
