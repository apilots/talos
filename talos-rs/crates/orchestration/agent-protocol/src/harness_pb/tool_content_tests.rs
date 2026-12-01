use super::*;
use prost::Message;

#[test]
fn all_file_change_operations_survive_complete_protobuf_roundtrips_without_a_patch() {
    for operation in [
        None,
        Some(TalosFileChangeOperation::Add),
        Some(TalosFileChangeOperation::Delete),
        Some(TalosFileChangeOperation::Modify),
        Some(TalosFileChangeOperation::Move),
        Some(TalosFileChangeOperation::Copy),
    ] {
        let expected = TalosContentItem::Diff {
            files: vec![TalosToolFileDiff {
                path: "/workspace/current.rs".into(),
                operation,
                old_path: Some("/workspace/original.rs".into()),
                hunks: Vec::new(),
                truncated: false,
            }],
        };
        let bytes = encode_tool_content(expected.clone())
            .unwrap()
            .encode_to_vec();
        let decoded = pb::ToolContent::decode(bytes.as_slice()).unwrap();
        assert_eq!(decode_tool_content(decoded).unwrap(), expected);
    }
}

#[test]
fn unspecified_and_unknown_file_change_operations_are_rejected() {
    for operation in [0, 999] {
        let wire = pb::ToolContent {
            content: Some(pb::tool_content::Content::Diff(pb::Diff {
                files: vec![pb::FileDiff {
                    path: "/workspace/current.rs".into(),
                    operation: Some(operation),
                    ..Default::default()
                }],
            })),
        };
        assert!(decode_tool_content(wire)
            .unwrap_err()
            .is_code(talos_error::ErrorCode::InvalidRequest));
    }
}
