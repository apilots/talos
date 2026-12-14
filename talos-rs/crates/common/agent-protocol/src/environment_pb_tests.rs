use super::*;
use crate::generated_pb_codecs as gen;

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
            gen::decode_preview_operation(gen::encode_preview_operation(request.clone()).unwrap())
                .unwrap(),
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
            gen::decode_preview_result(gen::encode_preview_result(response.clone()).unwrap())
                .unwrap(),
            response
        );
    }
}

#[test]
fn git_placement_retains_identity_and_full_base_through_worker_wire() {
    use crate::environment_worktree_operation_pb::*;
    use prost::Message;
    use talos_types::*;
    let request = WorktreeRequest {
        session_id: "session".into(),
        operation_id: "operation".into(),
        directory: Some("/repository/worktree".into()),
        caller: Some(AgentCaller {
            session_id: "session".into(),
            turn_id: "turn".into(),
            agent_id: "agent".into(),
        }),
        command: WorktreeCommand::Place {
            placement: GitPlacement::CreateWorktree {
                base_ref: Some("refs/remotes/origin/feature".into()),
            },
        },
    };
    let encoded = encode_worktree_request(request.clone()).unwrap();
    let encoded = pb::WorkerWorktreeOperation::decode(encoded.encode_to_vec().as_slice()).unwrap();
    assert_eq!(decode_worktree_request(encoded).unwrap(), request);
}

#[test]
fn worktree_results_preserve_binding_occupancy_and_removal_flags() {
    use crate::environment_worktree_operation_pb::*;
    use prost::Message;
    use talos_types::*;
    let request = WorktreeRequest {
        session_id: "session".into(),
        operation_id: "remove".into(),
        directory: None,
        caller: None,
        command: WorktreeCommand::Remove {
            checkout: "/linked".into(),
            delete_branch: true,
            target_rev: Some("refs/heads/main".into()),
            force_discard: true,
        },
    };
    let encoded = encode_worktree_request(request.clone()).unwrap();
    let encoded = pb::WorkerWorktreeOperation::decode(encoded.encode_to_vec().as_slice()).unwrap();
    assert_eq!(decode_worktree_request(encoded).unwrap(), request);

    let land_request = WorktreeRequest {
        session_id: "session".into(),
        operation_id: "land".into(),
        directory: Some("/repo".into()),
        caller: None,
        command: WorktreeCommand::Land {
            checkout: "/linked".into(),
            target_branch_or_rev: Some("main".into()),
        },
    };
    let encoded = encode_worktree_request(land_request.clone()).unwrap();
    let encoded = pb::WorkerWorktreeOperation::decode(encoded.encode_to_vec().as_slice()).unwrap();
    assert_eq!(decode_worktree_request(encoded).unwrap(), land_request);

    let result = WorktreeUpdate::Completed(WorktreeResult {
        binding: Some(SessionWorktreeBinding {
            checkout_root: "/linked".into(),
            git_common_directory: "/repo/.git".into(),
            git_directory: "/repo/.git/worktrees/linked".into(),
        }),
        worktrees: vec![WorktreeEntry {
            checkout: "/linked".into(),
            branch: Some("refs/heads/feature".into()),
            session_id: Some("session".into()),
        }],
        land: Some(WorktreeLandResult {
            source_rev: "abc123".into(),
            target_rev: "def456".into(),
            files_changed: 3,
            insertions: 12,
            deletions: 4,
        }),
    });
    for result in [
        result,
        WorktreeUpdate::Notice(GitPlacementNotice {
            operation_id: "checkout".into(),
            action: GitPlacementAction::Checkout,
            status: GitPlacementStatus::Succeeded {
                branch: "main".into(),
                checkout: None,
            },
        }),
    ] {
        let encoded = pb::WorktreeOperationResponse {
            update: Some(encode_worktree_update(result.clone()).unwrap()),
        };
        let encoded =
            pb::WorktreeOperationResponse::decode(encoded.encode_to_vec().as_slice()).unwrap();
        assert_eq!(decode_worktree_update(encoded).unwrap(), result);
    }
}

#[test]
fn session_activity_rejects_oversized_history_and_task_output_before_dispatch() {
    let history = |text| SessionActivityResponse::NativeHistory {
        messages: vec![NativeHistoryMessage {
            id: "entry".into(),
            role: "assistant".into(),
            text,
        }],
    };
    let text = "x".repeat(crate::MAX_EXECUTION_PAGE_BYTES);
    let tasks = SessionActivityResponse::BackgroundWork {
        items: vec![AgentWorkItem {
            kind: AgentWorkKind::Terminal,
            id: "job".into(),
            title: None,
            status: None,
            cancellable: true,
            output: vec![TalosContentItem::Text { text: text.clone() }],
        }],
    };
    for response in [history(text), tasks] {
        assert!(encode_session_activity_result(response)
            .unwrap_err()
            .is_code(ErrorCode::InvalidRequest));
    }
    let response = history("ready".into());
    let wire = encode_session_activity_result(response.clone()).unwrap();
    assert_eq!(gen::decode_session_activity_result(wire).unwrap(), response);
}
