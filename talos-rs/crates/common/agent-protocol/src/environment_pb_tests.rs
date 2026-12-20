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
fn worktree_creation_needs_no_name_and_rejects_external_naming_context() {
    use serde_json::json;
    use talos_types::{GitPlacement, WorktreeAction};
    let placement = json!({"kind": "createWorktree"});
    assert!(serde_json::from_value::<GitPlacement>(placement.clone()).is_ok());
    assert!(serde_json::from_value::<WorktreeAction>(json!({"action":"create"})).is_ok());
    for key in ["taskName", "taskInput", "checkout", "projectName"] {
        let mut input = placement.clone();
        input[key] = json!("external");
        assert!(serde_json::from_value::<GitPlacement>(input).is_err());
    }
}

#[test]
fn worktree_transport_preserves_text_order_and_bounds_utf8_without_attachments() {
    let input = AgentUserInput {
        content: vec![
            AgentUserContent::File {
                file_id: "file".into(),
            },
            AgentUserContent::Text { text: "  ".into() },
            AgentUserContent::Text {
                text: "first".into(),
            },
            AgentUserContent::Text {
                text: "修".repeat(1024),
            },
            AgentUserContent::Text {
                text: "later".into(),
            },
        ],
    };
    let message = crate::completed_agent_user_input("turn", "message", input, 1).unwrap();
    assert_eq!(
        crate::placement_text_blocks(&message),
        vec![
            "  ".to_owned(),
            "first".to_owned(),
            "修".repeat((2048 - 7) / 3)
        ],
    );
}

#[test]
fn git_placement_retains_identity_and_full_base_through_worker_wire() {
    use crate::environment_worktree_operation_pb::*;
    use prost::Message;
    use talos_types::*;
    let request = WorktreeRequest {
        turn_text: vec!["修复超时".into(), "next".into()],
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
                branch_name: Some("fix-session-timeout".into()),
                base_ref: Some("refs/remotes/origin/feature".into()),
            },
        },
    };
    let json = serde_json::to_string(&request).unwrap();
    assert!(!json.contains("修复超时"));
    let receipt: WorktreeRequest = serde_json::from_str(&json).unwrap();
    assert!(receipt.turn_text.is_empty());
    assert_eq!(receipt.command, request.command);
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
        turn_text: vec![],
        session_id: "session".into(),
        operation_id: "remove".into(),
        directory: None,
        caller: None,
        command: WorktreeCommand::Remove {
            checkout: "/linked".into(),
            delete_branch: true,
        },
    };
    let encoded = encode_worktree_request(request.clone()).unwrap();
    let encoded = pb::WorkerWorktreeOperation::decode(encoded.encode_to_vec().as_slice()).unwrap();
    assert_eq!(decode_worktree_request(encoded).unwrap(), request);
    let result = WorktreeUpdate::Completed(WorktreeResult {
        unavailable: true,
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
