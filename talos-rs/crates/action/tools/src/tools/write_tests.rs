use super::*;
use talos_types::talos::TalosContentItem;

#[tokio::test]
async fn execute_payload_returns_diff_content_item() {
    let dir = tempfile::tempdir().expect("temp dir should create");
    let path = dir.path().join("demo.txt");
    let tool = WriteTool;

    let payload = tool
        .execute_payload(
            serde_json::json!({"path": path, "content": "alpha\n"}),
            crate::test_support::full_access_file_context(
                ToolContext::new("session", "user").with_project_root(dir.path()),
            ),
        )
        .await
        .expect("write should succeed");

    let (_, content_items) = crate::test_support::function_output(payload);
    assert!(matches!(
        content_items.first(),
        Some(TalosContentItem::Diff { files }) if files.len() == 1
    ));
}
