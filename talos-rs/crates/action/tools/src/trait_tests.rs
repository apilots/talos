use super::*;
use talos_error::TalosError;

struct DefaultGuardTool;

#[async_trait]
impl Tool for DefaultGuardTool {
    fn name(&self) -> &str {
        "default_guard_tool"
    }

    fn description(&self) -> &str {
        "default guard tool"
    }

    async fn execute_payload(
        &self,
        _input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        Ok(ToolOutputPayload::success_text("ok"))
    }
}

struct CustomGuardTool;

#[async_trait]
impl Tool for CustomGuardTool {
    fn name(&self) -> &str {
        "custom_guard_tool"
    }

    fn description(&self) -> &str {
        "custom guard tool"
    }

    fn validate_input(&self, _input: &Value) -> TalosResult<()> {
        Err(TalosError::new(
            talos_error::ErrorCode::InvalidRequest,
            "input rejected".to_string(),
        ))
    }

    fn check_permissions(&self, _input: &Value, _context: &ToolContext) -> TalosResult<()> {
        Err(TalosError::authorization_denied())
    }

    async fn execute_payload(
        &self,
        _input: Value,
        _context: ToolContext,
    ) -> TalosResult<ToolOutputPayload> {
        Ok(ToolOutputPayload::success_text("ok"))
    }
}

#[test]
fn default_guards_allow_input_and_permissions() {
    let tool = DefaultGuardTool;
    let input = serde_json::json!({"path": "demo.txt"});
    let context = ToolContext::anonymous();

    assert!(tool.validate_input(&input).is_ok());
    assert!(tool.check_permissions(&input, &context).is_ok());
}

#[test]
fn custom_guards_can_override_validation_and_permissions() {
    let tool = CustomGuardTool;
    let input = serde_json::json!({"path": "demo.txt"});
    let context = ToolContext::anonymous();

    let validation_error = tool.validate_input(&input).unwrap_err();
    assert!(validation_error.is_code(talos_error::ErrorCode::InvalidRequest));

    let permission_error = tool.check_permissions(&input, &context).unwrap_err();
    assert!(permission_error.is_code(talos_error::ErrorCode::PermissionDenied));
}

#[tokio::test]
async fn execute_payload_is_the_required_runtime_contract() {
    let tool = DefaultGuardTool;
    let payload = tool
        .execute_payload(serde_json::json!({}), ToolContext::default())
        .await
        .expect("payload execution should succeed");

    match payload {
        ToolOutputPayload::Function {
            success,
            structured_content,
            ..
        } => {
            assert!(success);
            assert_eq!(
                structured_content,
                Some(serde_json::json!({"result": "ok"}))
            );
        }
        other => panic!("expected function payload, got {other:?}"),
    }
}

#[test]
fn filesystem_and_memory_tool_schemas_preserve_required_fields_and_bounds() {
    use crate::runtimes::fs_edit::EditFileRequest;
    use crate::runtimes::fs_read::ReadFileRequest;
    use crate::runtimes::fs_write::WriteFileRequest;
    use crate::{EditTool, MemoryGetTool, MemorySearchTool, ReadTool, WriteTool};

    let assert_required_strings = |tool: &dyn Tool, fields: &[&str]| {
        let schema = tool.parameters_schema().unwrap();
        let required: Vec<String> = schema
            .get("required")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default()
            .into_iter()
            .filter_map(|v| v.as_str().map(str::to_owned))
            .collect();
        for field in fields {
            assert!(required.contains(&(*field).to_string()), "missing {field}");
            assert_eq!(
                schema["properties"][field]["type"],
                serde_json::json!("string"),
                "{field} schema must be non-nullable string: {schema}"
            );
            assert!(
                schema["properties"][field].get("default").is_none(),
                "{field} schema must not expose default: {schema}"
            );
        }
    };

    assert_required_strings(&ReadTool, &["path"]);
    assert_required_strings(&WriteTool, &["path", "content"]);
    assert_required_strings(&EditTool, &["path", "old_string", "new_string"]);

    assert!(
        serde_json::from_value::<ReadFileRequest>(serde_json::json!({
            "file_path": "a.txt"
        }))
        .is_ok()
    );
    assert!(
        serde_json::from_value::<WriteFileRequest>(serde_json::json!({
            "file_path": "a.txt",
            "content": "hi"
        }))
        .is_ok()
    );
    assert!(
        serde_json::from_value::<EditFileRequest>(serde_json::json!({
            "file_path": "a.txt",
            "find": "a",
            "replace": "b"
        }))
        .is_ok()
    );

    let get_schema = MemoryGetTool.parameters_schema().unwrap();
    assert_eq!(get_schema["required"], serde_json::json!(["memoryId"]));
    assert!(get_schema["properties"].get("nodeId").is_none());

    let search_schema = MemorySearchTool.parameters_schema().unwrap();
    assert_eq!(search_schema["required"], serde_json::json!(["query"]));
    assert!(search_schema["properties"].get("nodeId").is_none());
    assert_eq!(search_schema["properties"]["limit"]["minimum"], 1);
    assert_eq!(search_schema["properties"]["limit"]["maximum"], 20);
}
