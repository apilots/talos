use super::*;

#[test]
fn validate_input_rejects_missing_path() {
    let tool = ReadTool;
    let error = tool
        .validate_input(&serde_json::json!({"offset": 1, "limit": 10}))
        .unwrap_err();

    assert!(error.is_code(talos_error::ErrorCode::InvalidRequest));
}

#[tokio::test]
async fn execute_payload_returns_file_read_content_item() {
    let file = tempfile::NamedTempFile::new().expect("temp file should create");
    tokio::fs::write(file.path(), "alpha\n")
        .await
        .expect("write should succeed");
    let tool = ReadTool;
    let payload = tool
        .execute_payload(
            serde_json::json!({"path": file.path(), "offset": 1, "limit": 10}),
            crate::test_support::full_access_file_context(
                ToolContext::new("session", "user")
                    .with_project_root(file.path().parent().expect("parent should exist")),
            ),
        )
        .await
        .expect("read should succeed");

    let ToolOutputPayload::Function { content_items, .. } = payload else {
        panic!("read should return function payload");
    };
    assert!(matches!(
        content_items.first(),
        Some(TalosContentItem::FileRead { content, .. }) if content == "alpha"
    ));
}

#[tokio::test]
async fn image_read_persists_authorized_bytes_and_returns_only_the_file_reference() {
    use futures_util::future::BoxFuture;
    use std::sync::Arc;
    use talos_llm_provider::Attachment;
    use talos_types::{FileInfo, FileScope};

    struct Images;
    impl crate::ToolImageStore for Images {
        fn save<'a>(
            &'a self,
            user: &'a str,
            images: Vec<Attachment>,
        ) -> BoxFuture<'a, TalosResult<Vec<FileInfo>>> {
            Box::pin(async move {
                assert_eq!(user, "image-owner");
                assert_eq!(images.len(), 1);
                assert_eq!(images[0].media_type, "image/png");
                Ok(vec![FileInfo {
                    file_id: "read-image".into(),
                    scope: FileScope::Personal,
                    original_filename: images[0].filename.clone(),
                    mime_type: images[0].media_type.clone(),
                    size_bytes: images[0].bytes.len() as u64,
                    tags: vec![],
                    metadata: Default::default(),
                    created_at: 0,
                    updated_at: 0,
                }])
            })
        }
        fn read<'a>(
            &'a self,
            _: &'a str,
            _: &'a [String],
        ) -> BoxFuture<'a, TalosResult<Vec<Attachment>>> {
            unreachable!("Read saves images through the existing file owner")
        }
    }
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("frame.dat");
    tokio::fs::write(&path, b"\x89PNG\r\n\x1a\nimage-bytes")
        .await
        .unwrap();
    let context = crate::test_support::full_access_file_context(
        ToolContext::new("image-turn", "image-owner")
            .with_project_root(dir.path())
            .with_image_store(Arc::new(Images)),
    );
    let result = ReadTool
        .execute_payload(serde_json::json!({"path":path}), context)
        .await
        .unwrap();
    let envelope = result.envelope();
    assert_eq!(
        envelope.content_items,
        vec![TalosContentItem::Image {
            file_id: "read-image".into(),
            mime_type: "image/png".into(),
            label: "frame.dat".into(),
        }]
    );
    result.validate_canonical_result().unwrap();
    assert!(!serde_json::to_string(&envelope)
        .unwrap()
        .contains("image-bytes"));
}
