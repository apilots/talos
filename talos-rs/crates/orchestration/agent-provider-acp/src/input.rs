//! Convert authorized Talos input into each ACP version's native prompt types.

use std::collections::VecDeque;
use std::path::Path;

use agent_client_protocol::{v1, v2};
use base64::Engine;
use talos_agent::{AgentResult, AttachmentReader, ResolvedAttachment, TurnFileScope};
use talos_agent_api::{AgentMessage, AgentMessageBlockContent};
use talos_error::{ErrorCode, TalosError};
use talos_types::{AgentMediaSource, AgentUserContent};

pub(crate) async fn v1(
    message: &AgentMessage,
    reader: Option<&dyn AttachmentReader>,
    scope: &TurnFileScope,
    capabilities: &v1::schema::PromptCapabilities,
) -> AgentResult<Vec<v1::schema::ContentBlock>> {
    use v1::schema::{AudioContent, ContentBlock, ResourceLink};
    let contents = user_contents(message)?;
    let mut files = read_files(&contents, reader, scope).await?;
    let mut prompt = Vec::with_capacity(contents.len());
    for content in contents {
        let block = match content {
            AgentUserContent::Text { text } => ContentBlock::from(text.clone()),
            AgentUserContent::File { .. } => {
                let file = files.pop_front().expect("resolved input file");
                let size = i64::try_from(file.size_bytes).map_err(|source| {
                    TalosError::from_source(
                        ErrorCode::UnsupportedAttachment,
                        "Attachment size exceeds ACP v1 limits",
                        source,
                    )
                })?;
                prompt.push(ContentBlock::ResourceLink(
                    ResourceLink::new(
                        file.filename.clone(),
                        format!("talos-file://{}", file.file_id),
                    )
                    .mime_type(file.media_type.clone())
                    .size(size),
                ));
                v1_file(file, capabilities)?
            }
            AgentUserContent::Audio { source, mime_type } => {
                require(
                    capabilities.audio,
                    "External Agent does not support audio input",
                )?;
                match source {
                    AgentMediaSource::InlineBase64 { data } => ContentBlock::Audio(
                        AudioContent::new(valid_base64(data)?, audio_mime(mime_type)?),
                    ),
                    AgentMediaSource::Url { url } => ContentBlock::ResourceLink(
                        ResourceLink::new("Audio", url.clone()).mime_type(mime_type.clone()),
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

pub(crate) async fn v2(
    message: &AgentMessage,
    reader: Option<&dyn AttachmentReader>,
    scope: &TurnFileScope,
    capabilities: &v2::schema::PromptCapabilities,
    commands: &[v2::schema::AvailableCommand],
) -> AgentResult<Vec<v2::schema::ContentBlock>> {
    use v2::schema::{AudioContent, ContentBlock, ResourceLink};
    let contents = user_contents(message)?;
    let mut files = read_files(&contents, reader, scope).await?;
    let mut prompt = Vec::with_capacity(contents.len());
    for content in contents {
        let block = match content {
            AgentUserContent::Text { text } => ContentBlock::from(text.clone()),
            AgentUserContent::File { .. } => {
                let file = files.pop_front().expect("resolved input file");
                prompt.push(ContentBlock::ResourceLink(
                    ResourceLink::new(
                        file.filename.clone(),
                        format!("talos-file://{}", file.file_id),
                    )
                    .mime_type(v2::schema::MediaType::from(file.media_type.clone()))
                    .size(file.size_bytes),
                ));
                v2_file(file, capabilities)?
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
                            .mime_type(mime_type.as_deref().map(v2::schema::MediaType::from)),
                    ),
                }
            }
            AgentUserContent::SkillSelection { path, .. } => {
                if !prompt.is_empty() || capabilities.skill.is_none() {
                    return Err(unsupported_skill());
                }
                ContentBlock::Skill(resolve_skill(path, commands).await?)
            }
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
    reader: Option<&dyn AttachmentReader>,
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
    let reader = reader.ok_or_else(|| {
        TalosError::new(
            ErrorCode::ProviderUnavailable,
            "External Agent attachment access is unavailable",
        )
    })?;
    let files = reader.read(scope, &ids).await?;
    if files.len() != ids.len() || files.iter().zip(&ids).any(|(file, id)| &file.file_id != id) {
        return Err(TalosError::internal(
            "Attachment reader did not return the requested files in order",
        ));
    }
    Ok(files.into())
}

fn v1_file(
    file: ResolvedAttachment,
    caps: &v1::schema::PromptCapabilities,
) -> AgentResult<v1::schema::ContentBlock> {
    use v1::schema::{
        AudioContent, BlobResourceContents, ContentBlock, EmbeddedResource,
        EmbeddedResourceResource, ImageContent, TextResourceContents,
    };
    let uri = format!("talos-file://{}", file.file_id);
    let media = file.media_type.to_ascii_lowercase();
    if media.starts_with("image/") {
        require(caps.image, "External Agent does not support image input")?;
        return Ok(ContentBlock::Image(
            ImageContent::new(encode(&file.bytes), file.media_type).uri(uri),
        ));
    }
    if media.starts_with("audio/") {
        require(caps.audio, "External Agent does not support audio input")?;
        return Ok(ContentBlock::Audio(AudioContent::new(
            encode(&file.bytes),
            file.media_type,
        )));
    }
    if media.starts_with("video/") {
        return Err(unsupported_video());
    }
    require(
        caps.embedded_context,
        "External Agent does not support embedded file input",
    )?;
    let resource = match std::str::from_utf8(&file.bytes) {
        Ok(text) => EmbeddedResourceResource::TextResourceContents(
            TextResourceContents::new(text, uri).mime_type(file.media_type),
        ),
        Err(_) => EmbeddedResourceResource::BlobResourceContents(
            BlobResourceContents::new(encode(&file.bytes), uri).mime_type(file.media_type),
        ),
    };
    Ok(ContentBlock::Resource(EmbeddedResource::new(resource)))
}

fn v2_file(
    file: ResolvedAttachment,
    caps: &v2::schema::PromptCapabilities,
) -> AgentResult<v2::schema::ContentBlock> {
    use v2::schema::{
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

async fn resolve_skill(
    path: &str,
    commands: &[v2::schema::AvailableCommand],
) -> AgentResult<v2::schema::SkillReference> {
    use v2::schema::{AvailableCommand, SkillReference};
    if !Path::new(path).is_absolute() {
        return Err(unsupported_skill());
    }
    let selected = talos_fs::canonicalize_path(Path::new(path))?;
    if !talos_fs::get_file_metadata(&selected)
        .await?
        .is_some_and(|metadata| metadata.is_file)
    {
        return Err(unsupported_skill());
    }
    let mut matching = None;
    for command in commands {
        let AvailableCommand::Skill(skill) = command else {
            continue;
        };
        let Some(advertised) = &skill.path else {
            continue;
        };
        if talos_fs::canonicalize_path(&advertised.0)? == selected {
            if matching.is_some() {
                return Err(unsupported_skill());
            }
            matching = Some(skill.name.clone());
        }
    }
    matching
        .map(SkillReference::new)
        .ok_or_else(unsupported_skill)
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
        "External Agent requires one advertised skill file as the first input block",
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
