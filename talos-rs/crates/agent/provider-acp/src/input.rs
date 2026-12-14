//! Map authorized user content to the ACP V2 SDK prompt contract.

use std::collections::VecDeque;
use std::sync::Arc;

use agent_client_protocol::v2::schema;
use agent_protocol::{AttachmentReader, ResolvedAttachment, TurnFileScope};
use base64::Engine;
use talos_agent::{AgentContext, AgentResult, AgentSessionContext};
use talos_agent_api::{AgentMessage, AgentMessageBlockContent, AgentMessageRole};
use talos_error::{ErrorCode, TalosError};
use talos_types::{AgentMediaSource, AgentUserContent};

/// Look up the current invocation's reader only when a prompt references files.
pub(crate) type AttachmentReaderResolver =
    Arc<dyn Fn(&AgentSessionContext) -> AgentResult<Arc<dyn AttachmentReader>> + Send + Sync>;

/// Bind the same trusted Workspace documents and Memory projection used by Kernel.
pub(crate) async fn workspace_context(
    context: &AgentContext,
    memory_reader: &dyn talos_memory::UserWorkspaceMemoryReader,
) -> AgentResult<String> {
    let memory = talos_prompt::load_user_workspace_memory(
        memory_reader,
        &talos_memory::MemoryScope {
            workspace_id: context.session.workspace.workspace_id.clone(),
            user_id: context.session.workspace.user_id.clone(),
            workspace_root: context.session.workspace.root.clone(),
        },
    )
    .await?;
    talos_prompt::PromptBuilder::new()
        .config(talos_prompt::PromptBuildConfig {
            workspace_dir: context
                .session
                .workspace
                .root
                .to_string_lossy()
                .into_owned(),
            ..talos_prompt::PromptBuildConfig::default()
        })
        .project_root(context.working_directory.clone())
        .user_workspace_memory(memory)
        .workspace_context()
        .await
}

// Some Agents derive a title by concatenating only text blocks. Keep the
// Workspace out of that stream where supported, and behind the user otherwise.
const WORKSPACE_MARKER: &str = "<talos-workspace>";
const WORKSPACE_URI: &str = "talos-workspace://context";

pub(crate) fn add_workspace(
    prompt: &mut Vec<schema::ContentBlock>,
    workspace: String,
    capabilities: &schema::PromptCapabilities,
) {
    let workspace = format!("{WORKSPACE_MARKER}\n{workspace}\n</talos-workspace>");
    if capabilities.embedded_context.is_some() {
        let contents = schema::TextResourceContents::new(workspace, WORKSPACE_URI)
            .mime_type(schema::MediaType::from("text/markdown"));
        prompt.insert(
            0,
            schema::ContentBlock::Resource(schema::EmbeddedResource::new(
                schema::EmbeddedResourceResource::TextResourceContents(contents),
            )),
        );
    } else {
        prompt.push(schema::ContentBlock::from(format!("\n\n{workspace}")));
    }
}

// Replay may flatten our embedded resource into a URI and a context wrapper.
// Strip only the injected region after assembling all chunks for this message.
pub(crate) fn strip_workspace(text: &mut String) {
    const WRAPPER: &str = "<context ref=\"talos-workspace://context\">";
    const END: &str = "</talos-workspace>";
    let Some(start) = text.find(WORKSPACE_MARKER) else {
        return;
    };
    let Some(end) = text.rfind(END).filter(|end| *end > start) else {
        return;
    };
    let prefix = text[..start].trim_end();
    let mut suffix = &text[end + END.len()..];
    let mut user = prefix;
    // Agy replays the embedded resource as a labeled text chunk before the prompt.
    if &text[..start] == "Content of talos-workspace://context:\n" {
        user = "";
    } else if let Some(before) = prefix.strip_suffix(WRAPPER) {
        user = before.trim_end();
        suffix = suffix
            .trim_start()
            .strip_prefix("</context>")
            .unwrap_or(suffix);
    }
    // Some adapters put the URI before the user's text and the body after it.
    user = user.strip_prefix(WORKSPACE_URI).unwrap_or(user);
    user = user.strip_suffix(WORKSPACE_URI).unwrap_or(user);
    *text = format!("{user}{suffix}").trim().to_owned();
}

pub(crate) fn native_title(title: &str) -> Option<String> {
    let user = title
        .split_once(WORKSPACE_MARKER)
        .map_or(title, |(user, _)| user);
    // A flattened resource can start with a link before its content.
    if user.contains(WORKSPACE_URI) || user.trim_start().starts_with("# Bootstrap:") {
        return None;
    }
    talos_types::normalize_session_title(user.trim())
}

pub(crate) async fn prompt(
    message: &AgentMessage,
    reader: impl FnOnce() -> AgentResult<Arc<dyn AttachmentReader>>,
    scope: &TurnFileScope,
    capabilities: &schema::PromptCapabilities,
) -> AgentResult<Vec<schema::ContentBlock>> {
    use schema::{AudioContent, ContentBlock, ResourceLink};
    if message.role != AgentMessageRole::User {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP prompt requires a User message",
        ));
    }
    let contents = user_contents(message)?;
    if contents.is_empty() {
        return Err(TalosError::new(
            ErrorCode::InvalidRequest,
            "ACP prompt cannot be empty",
        ));
    }
    let mut files = read_files(&contents, reader, scope).await?;
    let mut prompt = Vec::with_capacity(contents.len());
    for content in contents {
        let block = match content {
            AgentUserContent::Text { text } => ContentBlock::from(text.clone()),
            AgentUserContent::File { .. } => {
                let file = files.pop_front().expect("resolved input file");
                input_file(file, capabilities)?
            }
            AgentUserContent::Audio { source, mime_type } => {
                require(
                    capabilities.audio.is_some(),
                    "External Agent does not support audio input",
                )?;
                match source {
                    AgentMediaSource::InlineBase64 { data } => ContentBlock::Audio(
                        AudioContent::new(valid_base64(data)?, audio_mime(mime_type)?),
                    ),
                    AgentMediaSource::Url { url } => ContentBlock::ResourceLink(
                        ResourceLink::new("Audio", url.clone())
                            .mime_type(mime_type.as_deref().map(schema::MediaType::from)),
                    ),
                }
            }
            AgentUserContent::SkillSelection { .. } => return Err(unsupported_skill()),
            AgentUserContent::Video { .. } => return Err(unsupported_video()),
            AgentUserContent::UserActionResponse { .. } => return Err(unexpected_response()),
        };
        prompt.push(block);
    }
    Ok(prompt)
}

fn user_contents(message: &AgentMessage) -> AgentResult<Vec<&AgentUserContent>> {
    message
        .blocks
        .iter()
        .map(|block| match &block.content {
            AgentMessageBlockContent::UserContent(content) => Ok(content),
            _ => Err(TalosError::new(
                ErrorCode::InvalidRequest,
                "External Agent input contains non-User content",
            )),
        })
        .collect()
}

async fn read_files(
    contents: &[&AgentUserContent],
    reader: impl FnOnce() -> AgentResult<Arc<dyn AttachmentReader>>,
    scope: &TurnFileScope,
) -> AgentResult<VecDeque<ResolvedAttachment>> {
    let ids: Vec<_> = contents
        .iter()
        .filter_map(|content| match content {
            AgentUserContent::File { file_id } => Some(file_id.clone()),
            _ => None,
        })
        .collect();
    if ids.is_empty() {
        return Ok(VecDeque::new());
    }
    let files = reader()?.read(scope, &ids).await?;
    if files.len() != ids.len() || files.iter().zip(&ids).any(|(file, id)| &file.file_id != id) {
        return Err(TalosError::internal(
            "Attachment reader did not return the requested files in order",
        ));
    }
    Ok(files.into())
}

fn input_file(
    file: ResolvedAttachment,
    caps: &schema::PromptCapabilities,
) -> AgentResult<schema::ContentBlock> {
    use schema::{
        AudioContent, BlobResourceContents, ContentBlock, EmbeddedResource,
        EmbeddedResourceResource, ImageContent, MediaType, TextResourceContents,
    };
    let uri = format!("talos-file://{}", file.file_id);
    let media = file.media_type.to_ascii_lowercase();
    if media.starts_with("image/") {
        require(
            caps.image.is_some(),
            "External Agent does not support image input",
        )?;
        return Ok(ContentBlock::Image(
            ImageContent::new(encode(&file.bytes), file.media_type).uri(uri),
        ));
    }
    if media.starts_with("audio/") {
        require(
            caps.audio.is_some(),
            "External Agent does not support audio input",
        )?;
        return Ok(ContentBlock::Audio(AudioContent::new(
            encode(&file.bytes),
            file.media_type,
        )));
    }
    if media.starts_with("video/") {
        return Err(unsupported_video());
    }
    require(
        caps.embedded_context.is_some(),
        "External Agent does not support embedded file input",
    )?;
    let resource = match std::str::from_utf8(&file.bytes) {
        Ok(text) => EmbeddedResourceResource::TextResourceContents(
            TextResourceContents::new(text, uri).mime_type(MediaType::from(file.media_type)),
        ),
        Err(_) => EmbeddedResourceResource::BlobResourceContents(
            BlobResourceContents::new(encode(&file.bytes), uri)
                .mime_type(MediaType::from(file.media_type)),
        ),
    };
    Ok(ContentBlock::Resource(EmbeddedResource::new(resource)))
}

fn audio_mime(mime: &Option<String>) -> AgentResult<String> {
    mime.as_ref()
        .filter(|mime| mime.to_ascii_lowercase().starts_with("audio/"))
        .cloned()
        .ok_or_else(|| {
            TalosError::new(
                ErrorCode::UnsupportedMediaType,
                "External Agent inline audio requires an audio MIME type",
            )
        })
}

fn valid_base64(data: &str) -> AgentResult<String> {
    base64::engine::general_purpose::STANDARD
        .decode(data)
        .map_err(|source| {
            TalosError::from_source(
                ErrorCode::InvalidRequest,
                "External Agent inline audio contains invalid base64 data",
                source,
            )
        })?;
    Ok(data.to_owned())
}

fn encode(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn require(supported: bool, message: &'static str) -> AgentResult<()> {
    if supported {
        Ok(())
    } else {
        Err(TalosError::new(ErrorCode::UnsupportedAttachment, message))
    }
}

fn unsupported_skill() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "This ACP Provider does not support skill input",
    )
}

fn unsupported_video() -> TalosError {
    TalosError::new(
        ErrorCode::UnsupportedMediaType,
        "The ACP protocol does not support video input",
    )
}

fn unexpected_response() -> TalosError {
    TalosError::new(
        ErrorCode::InvalidRequest,
        "External Agent permission responses must use their pending action",
    )
}

#[cfg(test)]
#[path = "input_tests.rs"]
mod tests;
