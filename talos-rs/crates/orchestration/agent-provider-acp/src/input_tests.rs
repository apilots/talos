use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex;

use super::*;
use talos_agent_api::{
    AgentMessageBlock, AgentMessageBlockStatus, AgentMessageRole, AgentMessageStatus,
};

#[derive(Default)]
struct Reader {
    files: Vec<ResolvedAttachment>,
    reads: Mutex<Vec<(TurnFileScope, Vec<String>)>>,
}

impl AttachmentReader for Reader {
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        file_ids: &'a [String],
    ) -> Pin<Box<dyn Future<Output = AgentResult<Vec<ResolvedAttachment>>> + Send + 'a>> {
        Box::pin(async move {
            self.reads
                .lock()
                .unwrap()
                .push((scope.clone(), file_ids.to_vec()));
            Ok(self.files.clone())
        })
    }
}

fn scope() -> TurnFileScope {
    TurnFileScope {
        owner_user_id: "owner".into(),
        project_id: Some("project".into()),
    }
}

fn message(contents: Vec<AgentUserContent>) -> AgentMessage {
    AgentMessage {
        message_id: "message".into(),
        turn_id: "turn".into(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        created_at: 1,
        completed_at: Some(1),
        blocks: contents
            .into_iter()
            .enumerate()
            .map(|(index, content)| AgentMessageBlock {
                block_id: format!("block-{index}"),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::UserContent(content),
                started_at: 1,
                completed_at: Some(1),
            })
            .collect(),
    }
}

fn file(id: &str, media_type: &str, bytes: Vec<u8>) -> ResolvedAttachment {
    ResolvedAttachment {
        file_id: id.into(),
        filename: format!("{id}.dat"),
        media_type: media_type.into(),
        size_bytes: bytes.len() as u64,
        bytes: bytes.into(),
    }
}

fn caps() -> v2::schema::PromptCapabilities {
    v2::schema::PromptCapabilities::new()
        .image(v2::schema::PromptImageCapabilities::new())
        .audio(v2::schema::PromptAudioCapabilities::new())
        .embedded_context(v2::schema::PromptEmbeddedContextCapabilities::new())
}

#[tokio::test]
async fn authorized_files_preserve_order_and_complete_text_blob_and_image_contents_in_both_versions(
) {
    let text = "complete file line\n".repeat(5000);
    let reader = Reader {
        files: vec![
            file("text", "text/plain", text.as_bytes().to_vec()),
            file("blob", "application/octet-stream", vec![0xff, 0x00]),
            file("image", "image/png", vec![0x89, 0x50]),
        ],
        ..Default::default()
    };
    let input = message(vec![
        AgentUserContent::Text {
            text: "  Keep spacing  ".into(),
        },
        AgentUserContent::File {
            file_id: "text".into(),
        },
        AgentUserContent::File {
            file_id: "blob".into(),
        },
        AgentUserContent::File {
            file_id: "image".into(),
        },
    ]);
    let expected = serde_json::json!([
        {"type":"text", "text":"  Keep spacing  "},
        {"type":"resource_link", "name":"text.dat", "uri":"talos-file://text", "mimeType":"text/plain", "size":text.len()},
        {"type":"resource", "resource":{"text":text, "uri":"talos-file://text", "mimeType":"text/plain"}},
        {"type":"resource_link", "name":"blob.dat", "uri":"talos-file://blob", "mimeType":"application/octet-stream", "size":2},
        {"type":"resource", "resource":{"blob":"/wA=", "uri":"talos-file://blob", "mimeType":"application/octet-stream"}},
        {"type":"resource_link", "name":"image.dat", "uri":"talos-file://image", "mimeType":"image/png", "size":2},
        {"type":"image", "data":"iVA=", "mimeType":"image/png", "uri":"talos-file://image"}
    ]);
    let v1_prompt = v1(
        &input,
        Some(&reader),
        &scope(),
        &v1::schema::PromptCapabilities::new()
            .image(true)
            .embedded_context(true),
    )
    .await
    .unwrap();
    let v2_prompt = v2(&input, Some(&reader), &scope(), &caps(), &[])
        .await
        .unwrap();

    assert_eq!(serde_json::to_value(v1_prompt).unwrap(), expected);
    assert_eq!(serde_json::to_value(v2_prompt).unwrap(), expected);
    assert_eq!(
        *reader.reads.lock().unwrap(),
        vec![
            (scope(), vec!["text".into(), "blob".into(), "image".into()]),
            (scope(), vec!["text".into(), "blob".into(), "image".into()]),
        ]
    );
}

#[tokio::test]
async fn audio_inline_and_url_use_native_audio_and_resource_link_blocks_without_downloading() {
    let input = message(vec![
        AgentUserContent::Audio {
            source: AgentMediaSource::InlineBase64 {
                data: "YXVkaW8=".into(),
            },
            mime_type: Some("audio/wav".into()),
        },
        AgentUserContent::Audio {
            source: AgentMediaSource::Url {
                url: "https://example.invalid/audio.wav".into(),
            },
            mime_type: Some("audio/wav".into()),
        },
    ]);
    let expected = serde_json::json!([
        {"type":"audio", "data":"YXVkaW8=", "mimeType":"audio/wav"},
        {"type":"resource_link", "name":"Audio", "uri":"https://example.invalid/audio.wav", "mimeType":"audio/wav"}
    ]);
    let v1_prompt = v1(
        &input,
        None,
        &scope(),
        &v1::schema::PromptCapabilities::new().audio(true),
    )
    .await
    .unwrap();
    let v2_prompt = v2(&input, None, &scope(), &caps(), &[]).await.unwrap();

    assert_eq!(serde_json::to_value(v1_prompt).unwrap(), expected);
    assert_eq!(serde_json::to_value(v2_prompt).unwrap(), expected);
}

#[tokio::test]
async fn file_input_requires_both_authorized_reader_and_advertised_content_capability() {
    let input = message(vec![AgentUserContent::File {
        file_id: "text".into(),
    }]);
    let missing_reader = v2(&input, None, &scope(), &caps(), &[]).await.unwrap_err();
    assert!(missing_reader.is_code(ErrorCode::ProviderUnavailable));
    let reader = Reader {
        files: vec![file("text", "text/plain", b"data".to_vec())],
        ..Default::default()
    };
    let unavailable = v2(
        &input,
        Some(&reader),
        &scope(),
        &v2::schema::PromptCapabilities::new(),
        &[],
    )
    .await
    .unwrap_err();
    assert!(unavailable.is_code(ErrorCode::UnsupportedAttachment));
}

#[tokio::test]
async fn video_is_explicitly_unsupported_even_with_all_official_prompt_capabilities() {
    let input = message(vec![AgentUserContent::Video {
        source: AgentMediaSource::InlineBase64 {
            data: "YQ==".into(),
        },
        mime_type: Some("video/mp4".into()),
    }]);
    let result = v2(&input, None, &scope(), &caps(), &[]).await.unwrap_err();
    assert!(result.is_code(ErrorCode::UnsupportedMediaType));
}

#[tokio::test]
async fn selected_skill_uses_the_advertised_name_of_the_exact_host_file() {
    use v2::schema::{AbsolutePath, AvailableCommand, PromptSkillCapabilities, Skill};
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("SKILL.md");
    std::fs::write(&path, "# Example skill").unwrap();
    let commands = vec![AvailableCommand::Skill(
        Skill::new("advertised-name", "Example").path(AbsolutePath::new(path.clone())),
    )];
    let input = message(vec![
        AgentUserContent::SkillSelection {
            name: "local-label".into(),
            path: path.to_string_lossy().into_owned(),
        },
        AgentUserContent::Text {
            text: "Use this skill".into(),
        },
    ]);
    let prompt = v2(
        &input,
        None,
        &scope(),
        &caps().skill(PromptSkillCapabilities::new()),
        &commands,
    )
    .await
    .unwrap();

    assert_eq!(
        serde_json::to_value(prompt).unwrap(),
        serde_json::json!([
            {"type":"skill", "name":"advertised-name"}, {"type":"text", "text":"Use this skill"}
        ])
    );
}

#[tokio::test]
async fn a_same_named_skill_from_another_file_does_not_substitute_for_the_selected_skill() {
    use v2::schema::{AbsolutePath, AvailableCommand, PromptSkillCapabilities, Skill};
    let directory = tempfile::tempdir().unwrap();
    let selected = directory.path().join("selected.md");
    let advertised = directory.path().join("advertised.md");
    std::fs::write(&selected, "Selected skill").unwrap();
    std::fs::write(&advertised, "Different skill").unwrap();
    let commands = vec![AvailableCommand::Skill(
        Skill::new("same-name", "Different file").path(AbsolutePath::new(advertised)),
    )];
    let input = message(vec![AgentUserContent::SkillSelection {
        name: "same-name".into(),
        path: selected.to_string_lossy().into_owned(),
    }]);
    let result = v2(
        &input,
        None,
        &scope(),
        &caps().skill(PromptSkillCapabilities::new()),
        &commands,
    )
    .await
    .unwrap_err();

    assert!(result.is_code(ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn skill_references_are_limited_to_one_first_block_and_are_not_downgraded_for_v1() {
    let selection = AgentUserContent::SkillSelection {
        name: "skill".into(),
        path: "/not-read.md".into(),
    };
    let input = message(vec![
        AgentUserContent::Text {
            text: "prefix".into(),
        },
        selection.clone(),
    ]);
    let result = v2(
        &input,
        None,
        &scope(),
        &caps().skill(v2::schema::PromptSkillCapabilities::new()),
        &[],
    )
    .await
    .unwrap_err();
    assert!(result.is_code(ErrorCode::InvalidRequest));
    let v1_result = v1(
        &message(vec![selection]),
        None,
        &scope(),
        &v1::schema::PromptCapabilities::new(),
    )
    .await
    .unwrap_err();
    assert!(v1_result.is_code(ErrorCode::InvalidRequest));
}
