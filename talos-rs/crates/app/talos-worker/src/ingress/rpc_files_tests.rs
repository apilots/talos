use super::*;
use agent_protocol::{managed_files::*, WorkerEnvironment, WorkerEnvironmentContext};
use talos_types::{FileScope, FileUpdateRequest, FileUploadRequest};

#[tokio::test]
async fn remote_files_enforce_lease_upload_order_and_explicit_commit() {
    let home = tempfile::tempdir().unwrap();
    let config = config(home.path());
    let mut settings = config.read().unwrap().clone();
    settings.apply_derived_paths();
    let store = talos_agent_store::WorkerExecutionStore::open(&settings.talos_paths().sqlite_db)
        .await
        .unwrap();
    let files = crate::manager::files::FileService::connect(&settings)
        .await
        .unwrap();
    let manager = crate::manager::Manager::new(config.clone(), Some(home.path().to_owned()))
        .with_execution_history(Arc::new(store))
        .with_files(Some(files));
    let manager = Arc::new(manager);
    let execution = crate::ingress::WorkerExecution::new(auth().node_id, config, vec![])
        .with_environment(manager.clone());
    let adapter = AgentHarnessRpcAdapter::new(execution);
    register(&adapter, 90);
    let connection = CancellationToken::new();
    let adapter = adapter.on_connection(connection.clone());
    let server = TlsServer::start(home, |builder| {
        builder.add_service(
            agent_pb::talos_server_service_server::TalosServerServiceServer::new(adapter),
        )
    })
    .await;
    let client = AgentEnvironmentClient::connect(&server.endpoint, server.trust(), auth())
        .await
        .unwrap();
    let actor = WorkerEnvironmentContext {
        user_id: "user-1".into(),
        ..Default::default()
    };
    let mut other = actor.clone();
    other.user_id = "foreign".into();
    assert!(client
        .list_files(other.clone(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    let project = agent_protocol::ProjectDetails {
        project_id: "project-1".into(),
        name: "Reports".into(),
        directory: "/reports".into(),
        created_at: 1,
        updated_at: 1,
    };
    let key = agent_protocol::ProjectKey {
        project_id: project.project_id.clone(),
    };
    assert!(client
        .import_project(other.clone(), project.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(client
        .retire_project(other.clone(), key.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(client
        .read_profile(other.clone(), Default::default())
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    assert!(client
        .agent_presentation(
            other,
            agent_protocol::AgentPresentationRequest {
                agent_id: "reports".into(),
                change: None
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::PermissionDenied));
    client
        .import_project(actor.clone(), project.clone())
        .await
        .unwrap();
    let request = FileUploadRequest {
        filename: "report.md".into(),
        scope: FileScope::Personal,
        tags: vec!["work".into()],
        metadata: Default::default(),
    };
    let scoped = FileUploadRequest {
        scope: FileScope::Project {
            project_id: key.project_id.clone(),
        },
        ..request.clone()
    };
    let first = client
        .begin_file_upload(actor.clone(), scoped.clone())
        .await
        .unwrap();
    assert!(client
        .retire_project(actor.clone(), key.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::Conflict));
    let chunk = ManagedFileChunk {
        upload_id: first.upload_id.clone(),
        offset: 0,
        data: bytes::Bytes::from_static(b"# report"),
    };
    client
        .write_file_chunk(actor.clone(), chunk.clone())
        .await
        .unwrap();
    assert!(client
        .write_file_chunk(actor.clone(), chunk.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::InvalidRequest));
    client
        .finish_file_upload(
            actor.clone(),
            ManagedFileFinish {
                upload_id: first.upload_id,
                size: 8,
                abort: true,
            },
        )
        .await
        .unwrap();
    client.retire_project(actor.clone(), key).await.unwrap();
    assert!(client
        .begin_file_upload(actor.clone(), scoped)
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(client
        .list_files(actor.clone(), ManagedFileQuery::default())
        .await
        .unwrap()
        .data
        .is_empty());
    let id = client
        .begin_file_upload(actor.clone(), request.clone())
        .await
        .unwrap()
        .upload_id;
    client
        .write_file_chunk(
            actor.clone(),
            ManagedFileChunk {
                upload_id: id.clone(),
                ..chunk
            },
        )
        .await
        .unwrap();
    client
        .write_file_chunk(
            actor.clone(),
            ManagedFileChunk {
                upload_id: id.clone(),
                offset: 8,
                data: bytes::Bytes::from_static(b" body"),
            },
        )
        .await
        .unwrap();
    let file = client
        .finish_file_upload(
            actor.clone(),
            ManagedFileFinish {
                upload_id: id,
                size: 13,
                abort: false,
            },
        )
        .await
        .unwrap()
        .file
        .unwrap();
    let updated = client
        .update_file(
            actor.clone(),
            FileUpdateRequest {
                file_id: file.file_id.clone(),
                tags: Some(vec![]),
                metadata: None,
            },
        )
        .await
        .unwrap();
    assert!(updated.tags.is_empty());
    let part = client
        .read_file_range(
            actor.clone(),
            ManagedFileRange {
                file_id: file.file_id,
                offset: 9,
                limit: 32,
                attachment: false,
            },
        )
        .await
        .unwrap();
    assert_eq!(&part.data[..], b"body");
    assert_eq!(part.file, updated);
    // A single input chunk crosses both the upload and range-read limits.
    let data = bytes::Bytes::from(vec![
        b'x';
        talos_types::FILE_PREVIEW_MAX_READ_BYTES as usize + 1
    ]);
    let uploaded = client
        .upload_file_stream(
            actor.clone(),
            request.clone(),
            Box::pin(futures_util::stream::iter([Ok(data.clone())])),
        )
        .await
        .unwrap();
    let read = talos_types::FileReadRequest {
        file_id: uploaded.file.file_id,
    };
    assert!(manager
        .read_file_content(actor.clone(), read.clone(), 1)
        .await
        .is_err_and(|error| error.is_code(ErrorCode::AttachmentLimitExceeded)));
    assert!(client
        .read_file_content(actor.clone(), read.clone(), 1)
        .await
        .is_err_and(|error| error.is_code(ErrorCode::AttachmentLimitExceeded)));
    let content = client
        .read_file_content(actor.clone(), read, data.len() as u64)
        .await
        .unwrap();
    assert_eq!(content.bytes, data);
    // Losing the carrier must release pending files even if the lease stays valid.
    let project_id = "project-2".to_owned();
    client
        .import_project(
            actor.clone(),
            agent_protocol::ProjectDetails {
                project_id: project_id.clone(),
                ..project
            },
        )
        .await
        .unwrap();
    client
        .begin_file_upload(
            actor.clone(),
            FileUploadRequest {
                scope: FileScope::Project {
                    project_id: project_id.clone(),
                },
                ..request
            },
        )
        .await
        .unwrap();
    connection.cancel();
    wait_until(|| async {
        manager
            .retire_project(
                actor.clone(),
                agent_protocol::ProjectKey {
                    project_id: project_id.clone(),
                },
            )
            .await
            .is_ok()
    })
    .await;
    server.close().await;
}
