use super::*;
use std::future::Future;
use std::pin::Pin;
use std::sync::Mutex as StdMutex;
use talos_types::FileScope;

#[derive(Default)]
pub(crate) struct Store(pub(crate) StdMutex<Vec<(String, ToolOutputFile)>>);
impl ToolImageStore for Store {
    fn save_files<'a>(
        &'a self,
        user: &'a str,
        files: Vec<ToolOutputFile>,
    ) -> Pin<Box<dyn Future<Output = AgentResult<Vec<FileInfo>>> + Send + 'a>> {
        Box::pin(async move {
            let mut saved = self.0.lock().unwrap();
            let mut result = Vec::new();
            for file in files {
                result.push(FileInfo {
                    file_id: format!("file-{}", saved.len()),
                    scope: FileScope::Personal,
                    original_filename: file.filename.clone(),
                    mime_type: file.mime_type.clone().unwrap(),
                    size_bytes: file.bytes.len() as u64,
                    tags: Vec::new(),
                    metadata: Default::default(),
                    created_at: 1,
                    updated_at: 1,
                });
                saved.push((user.to_owned(), file));
            }
            Ok(result)
        })
    }
    fn save<'a>(
        &'a self,
        _: &'a str,
        _: Vec<talos_llm_provider::Attachment>,
    ) -> Pin<Box<dyn Future<Output = AgentResult<Vec<FileInfo>>> + Send + 'a>> {
        Box::pin(async { panic!("ACP uses managed output files") })
    }
    fn read<'a>(
        &'a self,
        _: &'a str,
        _: &'a [String],
    ) -> Pin<Box<dyn Future<Output = AgentResult<Vec<talos_llm_provider::Attachment>>> + Send + 'a>>
    {
        Box::pin(async { panic!("ACP does not read output files") })
    }
}

#[tokio::test]
async fn media_is_stored_for_the_authenticated_owner_once_and_only_refs_enter_messages() {
    let store = Arc::new(Store::default());
    let output = Output::new(Some(store.clone()), "owner".into());
    let image =
        ContentBlock::Image(ImageContent::new("AQI=", "image/png").uri("file:///vendor/image.png"));
    let first = output
        .block(image.clone(), AgentAttachmentRole::Assistant)
        .await
        .unwrap();
    let second = output
        .block(image, AgentAttachmentRole::Reasoning)
        .await
        .unwrap();
    assert!(
        matches!(&first[0],AgentMessageBlockContent::Attachment(file) if file.file_id=="file-0" && file.role==AgentAttachmentRole::Assistant)
    );
    assert!(
        matches!(&second[0],AgentMessageBlockContent::Attachment(file) if file.file_id=="file-0" && file.role==AgentAttachmentRole::Reasoning)
    );
    assert!(
        matches!(&first[1],AgentMessageBlockContent::ResourceReference(resource) if resource.uri=="file:///vendor/image.png")
    );
    let saved = store.0.lock().unwrap();
    assert_eq!(saved.len(), 1);
    assert_eq!(saved[0].0, "owner");
    assert_eq!(saved[0].1.bytes.as_ref(), [1, 2]);
    assert_eq!(saved[0].1.mime_type.as_deref(), Some("image/png"));
    assert_eq!(saved[0].1.purpose, ToolOutputFilePurpose::AgentOutput);
}

#[tokio::test]
async fn resources_and_tool_media_keep_their_original_uri_mime_and_file_identity() {
    let store = Arc::new(Store::default());
    let output = Output::new(Some(store.clone()), "owner".into());
    let resource = ContentBlock::Resource(EmbeddedResource::new(
        EmbeddedResourceResource::BlobResourceContents(
            BlobResourceContents::new("/wA=", "vendor://object")
                .mime_type("application/octet-stream"),
        ),
    ));
    let content = output.tool(ToolCallContent::from(resource)).await.unwrap();
    assert!(
        matches!(&content[0],TalosContentItem::File {file_id,mime_type,..} if file_id=="file-0" && mime_type=="application/octet-stream")
    );
    assert!(
        matches!(&content[1],TalosContentItem::ExternalResourceRef {uri,..} if uri=="vendor://object")
    );
    assert_eq!(store.0.lock().unwrap()[0].1.bytes.as_ref(), [255, 0]);
}
