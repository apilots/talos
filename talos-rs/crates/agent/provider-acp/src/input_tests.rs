use super::*;
use talos_agent_api::{AgentMessageBlock, AgentMessageBlockStatus, AgentMessageStatus};

fn message(contents: Vec<AgentUserContent>) -> AgentMessage {
    AgentMessage {
        message_id: "input".into(),
        turn_id: "turn".into(),
        role: AgentMessageRole::User,
        status: AgentMessageStatus::Completed,
        blocks: contents
            .into_iter()
            .enumerate()
            .map(|(index, content)| AgentMessageBlock {
                block_id: format!("input-{index}"),
                status: AgentMessageBlockStatus::Completed,
                content: AgentMessageBlockContent::UserContent(content),
                started_at: 0,
                completed_at: Some(0),
            })
            .collect(),
        created_at: 0,
        completed_at: Some(0),
    }
}

struct Files;

impl AttachmentReader for Files {
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        ids: &'a [String],
    ) -> std::pin::Pin<
        Box<dyn std::future::Future<Output = AgentResult<Vec<ResolvedAttachment>>> + Send + 'a>,
    > {
        Box::pin(async move {
            assert_eq!(scope.owner_user_id, "owner");
            assert_eq!(scope.project_id.as_deref(), Some("project"));
            Ok(ids
                .iter()
                .map(|id| ResolvedAttachment {
                    file_id: id.clone(),
                    filename: "note.txt".into(),
                    media_type: "text/plain".into(),
                    size_bytes: 4,
                    bytes: b"note".to_vec().into(),
                })
                .collect())
        })
    }
}

fn scope() -> TurnFileScope {
    TurnFileScope {
        owner_user_id: "owner".into(),
        project_id: Some("project".into()),
    }
}

#[tokio::test]
async fn rich_prompt_resolves_files_in_authorized_scope_and_preserves_order() {
    let input = message(vec![
        AgentUserContent::Text {
            text: "read".into(),
        },
        AgentUserContent::File {
            file_id: "file-1".into(),
        },
        AgentUserContent::Audio {
            source: AgentMediaSource::InlineBase64 {
                data: "c291bmQ=".into(),
            },
            mime_type: Some("audio/wav".into()),
        },
    ]);
    let capabilities = schema::PromptCapabilities::new()
        .embedded_context(schema::PromptEmbeddedContextCapabilities::new())
        .audio(schema::PromptAudioCapabilities::new());
    let result = prompt(&input, || Ok(Arc::new(Files)), &scope(), &capabilities)
        .await
        .unwrap();
    assert_eq!(
        result,
        vec![
            schema::ContentBlock::from("read"),
            schema::ContentBlock::Resource(schema::EmbeddedResource::new(
                schema::EmbeddedResourceResource::TextResourceContents(
                    schema::TextResourceContents::new("note", "talos-file://file-1")
                        .mime_type(schema::MediaType::from("text/plain"))
                )
            )),
            schema::ContentBlock::Audio(schema::AudioContent::new("c291bmQ=", "audio/wav")),
        ]
    );
}

#[tokio::test]
async fn unsupported_input_is_rejected_before_sdk_prompt_submission() {
    let file = message(vec![AgentUserContent::File {
        file_id: "file-1".into(),
    }]);
    let capabilities = schema::PromptCapabilities::new();
    let error = prompt(&file, || Ok(Arc::new(Files)), &scope(), &capabilities)
        .await
        .unwrap_err();
    assert!(error.is_code(ErrorCode::UnsupportedAttachment));
    let audio = message(vec![AgentUserContent::Audio {
        source: AgentMediaSource::InlineBase64 {
            data: "invalid!".into(),
        },
        mime_type: Some("audio/wav".into()),
    }]);
    let capabilities = capabilities.audio(schema::PromptAudioCapabilities::new());
    assert!(prompt(
        &audio,
        || panic!("unexpected file access"),
        &scope(),
        &capabilities
    )
    .await
    .unwrap_err()
    .is_code(ErrorCode::InvalidRequest));
}

#[test]
fn native_history_only_keeps_the_user_part_of_flattened_workspace_content() {
    let mut text = format!("{WORKSPACE_URI}Review docs\n<context ref=\"{WORKSPACE_URI}\">{WORKSPACE_MARKER}private memory</talos-workspace></context>");
    strip_workspace(&mut text);
    assert_eq!(text, "Review docs");
}

#[test]
fn agy_history_removes_the_resource_label_only_with_its_workspace() {
    let label = format!("Content of {WORKSPACE_URI}:");
    let prompt = format!("{label}\nReview docs");
    let mut text = format!("{label}\n{WORKSPACE_MARKER}private memory</talos-workspace>\n{prompt}");
    strip_workspace(&mut text);
    assert_eq!(text, prompt);
}
