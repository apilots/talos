use super::*;

#[test]
fn tool_content_item_rejects_unknown_type() {
    let error = serde_json::from_value::<TalosContentItem>(serde_json::json!({
        "type": "future_item",
        "value": {}
    }))
    .expect_err("unknown content item type should fail fast");

    assert!(error.to_string().contains("future_item"));
}

#[test]
fn semantic_json_values_serialize_as_their_payload_without_an_envelope() {
    let value = serde_json::json!({"memoryId": "memory-1"});

    assert_eq!(
        serde_json::to_value(ToolArguments::from(value.clone())).unwrap(),
        value
    );
}

#[test]
fn file_diff_operations_are_typed_nullable_and_preserve_all_source_operations() {
    for (operation, wire) in [
        (None, serde_json::Value::Null),
        (
            Some(TalosFileChangeOperation::Add),
            serde_json::json!("add"),
        ),
        (
            Some(TalosFileChangeOperation::Delete),
            serde_json::json!("delete"),
        ),
        (
            Some(TalosFileChangeOperation::Modify),
            serde_json::json!("modify"),
        ),
        (
            Some(TalosFileChangeOperation::Move),
            serde_json::json!("move"),
        ),
        (
            Some(TalosFileChangeOperation::Copy),
            serde_json::json!("copy"),
        ),
    ] {
        let expected = TalosToolFileDiff {
            path: "current.rs".into(),
            operation,
            old_path: Some("original.rs".into()),
            hunks: Vec::new(),
            truncated: false,
        };
        let value = serde_json::to_value(&expected).unwrap();
        assert_eq!(value["operation"], wire);
        assert_eq!(
            serde_json::from_value::<TalosToolFileDiff>(value).unwrap(),
            expected
        );
    }
}

#[test]
fn retained_file_diffs_without_source_operations_remain_unknown() {
    let retained: TalosToolFileDiff = serde_json::from_value(serde_json::json!({
        "path": "current.rs", "hunks": [], "truncated": false
    }))
    .unwrap();
    assert_eq!(retained.operation, None);
    assert_eq!(
        serde_json::to_value(retained).unwrap()["operation"],
        serde_json::Value::Null
    );
}
