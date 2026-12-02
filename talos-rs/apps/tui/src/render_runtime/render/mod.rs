//! Projection renderers for the render runtime.

pub(crate) mod history;
pub(crate) mod live;
pub(crate) mod ratatui;
mod subagent_projection;
pub(crate) mod timeline;
pub(crate) mod tool_copy;
pub(crate) mod tool_projection;

fn attachment_display(value: &talos_sdk::AgentAttachment) -> String {
    format!(
        "Attachment ({:?}): {} [{}] ({})",
        value.role, value.label, value.mime_type, value.file_id
    )
}

fn resource_reference_display(value: &talos_sdk::AgentResourceReference) -> String {
    format!(
        "Resource ({:?}): {} ({})",
        value.role,
        value.title.as_deref().unwrap_or(&value.uri),
        value.uri
    )
}

pub(crate) fn user_input_display(text: &str, file_ids: &[String]) -> String {
    match (text.trim().is_empty(), file_ids.len()) {
        (_, 0) => text.to_string(),
        (true, count) => format!("[{count} attachment(s)]"),
        (false, count) => format!("{text}\n[{count} attachment(s)]"),
    }
}
