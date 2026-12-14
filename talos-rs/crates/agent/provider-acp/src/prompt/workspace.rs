//! Workspace projection and removal of its transport framing during replay.
use agent_client_protocol::v2::schema;
use serde::{Deserialize, Serialize};
use talos_agent::{AgentResult, AgentSessionContext};

/// Only revisions of context delivered to the native conversation, never document bodies.
#[derive(Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub(crate) struct ContextRevision {
    #[serde(skip_serializing_if = "Option::is_none")]
    instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    memory: Option<String>,
}

impl ContextRevision {
    pub(crate) fn is_empty(&self) -> bool {
        self.instructions.is_none() && self.memory.is_none()
    }
}

pub(crate) async fn session_instructions(
    session: &AgentSessionContext,
    supports_system_prompt: bool,
) -> AgentResult<Option<String>> {
    if supports_system_prompt {
        Ok(Some(instructions(session).await?))
    } else {
        Ok(None)
    }
}

/// Native Agents own project rules. Scheduled checks and mutable Memory
/// do not belong in the stable Session instructions.
async fn instructions(session: &AgentSessionContext) -> AgentResult<String> {
    let mut config = talos_prompt::PromptBuildConfig {
        workspace_dir: session.workspace.root.to_string_lossy().into_owned(),
        ..Default::default()
    };
    config.prompt.bootstrap.include_heartbeat = false;
    talos_prompt::PromptBuilder::new()
        .config(config)
        .workspace_instructions()
        .await
}

/// Append changed context after visible user content. Commit its revision only
/// when the foreground Turn completes, including after interactive approval.
pub(super) async fn append_updates(
    prompt: &mut Vec<schema::ContentBlock>,
    session: &AgentSessionContext,
    memory_reader: &dyn talos_memory::UserWorkspaceMemoryReader,
    previous: &ContextRevision,
    system_prompt: bool,
    capabilities: &schema::PromptCapabilities,
) -> AgentResult<ContextRevision> {
    let mut updates = Vec::new();
    let mut revision = ContextRevision::default();
    let text = instructions(session).await?;
    revision.instructions = Some(talos_prompt::compute_prompt_fingerprint(&[&text]));
    if !system_prompt && revision.instructions != previous.instructions {
        updates.push(text);
    }
    let snapshot = memory_reader
        .read(&talos_memory::MemoryScope {
            workspace_id: session.workspace.workspace_id.clone(),
            user_id: session.workspace.user_id.clone(),
            workspace_root: session.workspace.root.clone(),
        })
        .await?;
    revision.memory = snapshot.version_token().map(str::to_owned);
    if revision.memory != previous.memory {
        updates.push(
            talos_prompt::UserWorkspaceMemoryPromptContext::from_snapshot(snapshot)?.render(),
        );
    }
    if !updates.is_empty() {
        append_context(prompt, updates.join("\n\n"), capabilities);
    }
    Ok(revision)
}

const WORKSPACE_MARKER: &str = "<talos-workspace>";
const WORKSPACE_URI: &str = "talos-workspace://context";

fn append_context(
    prompt: &mut Vec<schema::ContentBlock>,
    workspace: String,
    capabilities: &schema::PromptCapabilities,
) {
    let workspace = format!("{WORKSPACE_MARKER}\n{workspace}\n</talos-workspace>");
    if capabilities.embedded_context.is_some() {
        let contents = schema::TextResourceContents::new(workspace, WORKSPACE_URI)
            .mime_type(schema::MediaType::from("text/markdown"));
        prompt.push(schema::ContentBlock::Resource(
            schema::EmbeddedResource::new(schema::EmbeddedResourceResource::TextResourceContents(
                contents,
            )),
        ));
    } else {
        prompt.push(schema::ContentBlock::from(format!("\n\n{workspace}")));
    }
}

// Replay may flatten our embedded resource into a URI and a context wrapper.
// Strip only the injected region after assembling all chunks for this message.
pub(crate) fn strip_workspace(text: &mut String) {
    const WRAPPER: &str = "<context ref=\"talos-workspace://context\">";
    const END: &str = "</talos-workspace>";
    let Some(end) = text.rfind(END) else {
        return;
    };
    // The user's text can itself mention the opening tag before the appended resource.
    let Some(start) = text[..end].rfind(WORKSPACE_MARKER) else {
        return;
    };
    let prefix = text[..start].trim_end();
    let mut suffix = &text[end + END.len()..];
    let mut user = prefix;
    // Some adapters flatten embedded resources with a label in the user message.
    if let Some(before) = prefix
        .strip_suffix("Content of talos-workspace://context:")
        .or_else(|| {
            prefix.strip_suffix("[Embedded Context] talos-workspace://context (text/markdown)")
        })
    {
        user = before.trim_end();
    } else if let Some(before) = prefix.strip_suffix(WRAPPER) {
        user = before.trim_end();
        suffix = suffix
            .trim_start()
            .strip_prefix("</context>")
            .unwrap_or(suffix);
    } else if !text[start + WORKSPACE_MARKER.len()..end].starts_with(['\r', '\n']) {
        // Plain-text fallback always starts its body on a new line.
        return;
    }
    // Some adapters put the URI before the user's text and the body after it.
    user = user.strip_prefix(WORKSPACE_URI).unwrap_or(user);
    user = user.strip_suffix(WORKSPACE_URI).unwrap_or(user);
    *text = format!("{user}{suffix}").trim().to_owned();
}

pub(crate) fn instructions_fingerprint(text: &str) -> String {
    talos_prompt::compute_prompt_fingerprint(&[text])
}

pub(crate) async fn instructions_changed(
    session: &AgentSessionContext,
    previous: &ContextRevision,
) -> AgentResult<bool> {
    let text = instructions(session).await?;
    let fingerprint = instructions_fingerprint(&text);
    Ok(previous.instructions.as_deref() != Some(fingerprint.as_str()))
}

pub(crate) fn native_title(title: &str) -> Option<String> {
    let mut user = title.to_owned();
    strip_workspace(&mut user);
    // A flattened resource can start with a link before its content.
    if user.contains(WORKSPACE_URI) || user.trim_start().starts_with("# Bootstrap:") {
        return None;
    }
    talos_types::normalize_session_title(user.trim())
}

#[cfg(test)]
#[path = "workspace_tests.rs"]
mod tests;
