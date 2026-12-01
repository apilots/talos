use super::*;

#[test]
fn preview_conversion_contract_preserves_chunk_and_document_results() {
    let metadata = FilePreviewMetadata {
        name: "report.docx".into(),
        mime_type: "application/vnd.openxmlformats-officedocument.wordprocessingml.document".into(),
        size_bytes: 7,
    };
    for request in [
        WorkerPreviewRequest::OpenFile {
            metadata,
            expires_at: 123,
            max_bytes: 456,
        },
        WorkerPreviewRequest::Write {
            handle: "worker-handle".into(),
            offset: 42,
            data: b"office".to_vec().into(),
        },
        WorkerPreviewRequest::PrepareDocument {
            handle: "worker-handle".into(),
            max_bytes: 456,
        },
    ] {
        assert_eq!(
            decode_preview_read(Some(encode_preview_read(request.clone()).unwrap())).unwrap(),
            request
        );
    }
    for response in [
        WorkerPreviewResponse::Written,
        WorkerPreviewResponse::Document(FilePreviewDocument::Pdf {
            resource_path: "__preview__/document.pdf".into(),
        }),
        WorkerPreviewResponse::Document(FilePreviewDocument::Unavailable {
            reason: FilePreviewDocumentUnavailable::ConverterUnavailable,
        }),
        WorkerPreviewResponse::Document(FilePreviewDocument::Unavailable {
            reason: FilePreviewDocumentUnavailable::ConversionFailed,
        }),
        WorkerPreviewResponse::Document(FilePreviewDocument::Unavailable {
            reason: FilePreviewDocumentUnavailable::TooLarge,
        }),
    ] {
        assert_eq!(
            decode_preview_content(encode_preview_content(response.clone()).unwrap()).unwrap(),
            response
        );
    }
}

#[test]
fn git_placement_retains_identity_and_full_base_through_worker_wire() {
    use crate::WorkerWorktreeRequest;
    use pb::session_worktree_request::Operation;
    use prost::Message;
    use talos_types::GitPlacement;
    let directory = std::path::PathBuf::from("/repository/worktree");
    let common = std::path::PathBuf::from("/repository/.git");
    let operation_id = uuid::Uuid::new_v4();
    let placement = GitPlacement::CreateWorktree {
        base_ref: Some("refs/remotes/origin/feature".into()),
    };
    let request = encode_worktree_operation(WorkerWorktreeRequest::Place {
        directory: directory.clone(),
        expected_common_directory: Some(common.clone()),
        operation_id,
        placement: placement.clone(),
    })
    .unwrap();
    let envelope = pb::SessionWorktreeRequest {
        operation: Some(request),
        ..Default::default()
    };
    let envelope = pb::SessionWorktreeRequest::decode(envelope.encode_to_vec().as_slice()).unwrap();
    let Some(Operation::Place(encoded)) = envelope.operation else {
        panic!("Git placement must survive the Worker envelope");
    };
    let WorkerWorktreeRequest::Place {
        directory: routed_directory,
        expected_common_directory,
        operation_id: routed_operation_id,
        placement: routed_placement,
    } = decode_worktree_placement(encoded).unwrap()
    else {
        panic!("Git placement must decode as a typed operation");
    };
    assert_eq!(
        (
            routed_directory,
            expected_common_directory,
            routed_operation_id,
            routed_placement
        ),
        (directory, Some(common), operation_id, placement)
    );
}
