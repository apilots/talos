use super::*;
use std::collections::BTreeMap;
use talos_store::{file::DatabaseFileStore, project::StorageProjectStore};

#[tokio::test]
async fn screenshots_use_owned_files_and_preserve_completed_uploads_on_later_failure() {
    let storage = talos_store::in_memory_storage_with_max_connections(5)
        .await
        .unwrap();
    let root = tempfile::tempdir().unwrap();
    let operator = opendal::Operator::new(
        opendal::services::Fs::default().root(root.path().to_str().unwrap()),
    )
    .unwrap()
    .finish();
    let service = Arc::new(
        FileService::new(
            Arc::new(DatabaseFileStore::new(&storage)),
            Arc::new(StorageProjectStore::new(storage).await.unwrap()),
            BTreeMap::from([("local".into(), operator)]),
            Default::default(),
            std::env::temp_dir().join("talos-test-uploads"),
        )
        .unwrap(),
    );
    let images: Arc<dyn ToolImageStore> = InvocationFiles::for_worker(service.clone());
    let png = Attachment::new(
        AttachmentKind::Image,
        "screenshot.png",
        "image/png",
        Vec::from(&b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"[..]).into(),
    );
    let saved = images.save("owner", vec![png.clone()]).await.unwrap();
    let ids = vec![saved[0].file_id.clone()];
    assert_eq!(images.read("owner", &ids).await.unwrap(), vec![png.clone()]);
    assert!(images
        .read("other-user", &ids)
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::ResourceNotFound));
    let mut mislabeled = png.clone();
    mislabeled.media_type = "image/jpeg".into();
    assert!(images
        .save("owner", vec![png, mislabeled])
        .await
        .unwrap_err()
        .is_code(talos_error::ErrorCode::UnsupportedMediaType));
    let listed = service
        .list(&Actor::regular("owner"), Default::default())
        .await
        .unwrap();
    assert_eq!(
        listed.data.len(),
        3,
        "completed files remain manageable after a later MIME mismatch"
    );
    assert!(listed.data.iter().all(|file| file.mime_type == "image/png"));
    let scoped = InvocationFiles::for_session(service.clone(), "owner".into(), None);
    let scoped_images = ToolImageStore::read(scoped.as_ref(), "workspace-namespace", &ids)
        .await
        .unwrap();
    assert_eq!(scoped_images.len(), 1);
    let files = AttachmentReader::read(
        scoped.as_ref(),
        &TurnFileScope {
            owner_user_id: "workspace-namespace".into(),
            project_id: None,
        },
        &ids,
    )
    .await
    .unwrap();
    assert_eq!(files[0].file_id, ids[0]);
}

struct ForeignFiles;

impl AttachmentReader for ForeignFiles {
    fn read<'a>(
        &'a self,
        scope: &'a TurnFileScope,
        ids: &'a [String],
    ) -> BoxFuture<'a, TalosResult<Vec<agent_protocol::ResolvedAttachment>>> {
        Box::pin(async move {
            assert_eq!(scope.owner_user_id, "owner");
            assert_eq!(ids, ["elsewhere"]);
            Ok(vec![agent_protocol::ResolvedAttachment {
                file_id: ids[0].clone(),
                filename: "remote.txt".into(),
                media_type: "text/plain".into(),
                size_bytes: 1,
                bytes: bytes::Bytes::from_static(b"x"),
            }])
        })
    }
}

#[tokio::test]
async fn registered_worker_keeps_tool_outputs_local_and_routes_only_foreign_ids_in_order() {
    let home = tempfile::tempdir().unwrap();
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
    config.storage.files.backends = BTreeMap::from([(
        config.storage.files.default.clone(),
        talos_config::FileStorageBackendConfig::Fs(talos_config::FsFileStorageConfig {
            root: home.path().join("objects"),
        }),
    )]);
    let service = FileService::open_standalone(&config).await.unwrap();
    let scoped = InvocationFiles::for_session(
        service.clone(),
        "owner".into(),
        Some(Arc::new(ForeignFiles)),
    );
    let png = Attachment::new(
        AttachmentKind::Image,
        "screenshot.png",
        "image/png",
        bytes::Bytes::from_static(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
    );
    let image = scoped
        .save("workspace-user", vec![png.clone()])
        .await
        .unwrap()
        .remove(0);
    let ids = [image.file_id];
    assert_eq!(
        ToolImageStore::read(scoped.as_ref(), "workspace-user", &ids)
            .await
            .unwrap(),
        vec![png]
    );
    let scope = TurnFileScope {
        owner_user_id: "workspace-user".into(),
        project_id: None,
    };
    let local = AttachmentReader::read(scoped.as_ref(), &scope, &ids)
        .await
        .unwrap();
    assert_eq!(local[0].file_id, ids[0]);
    let mixed = ["elsewhere".to_owned(), ids[0].clone()];
    let resolved = AttachmentReader::read(scoped.as_ref(), &scope, &mixed)
        .await
        .unwrap();
    assert_eq!(resolved[0].file_id, mixed[0]);
    assert_eq!(resolved[1], local[0]);
    drop(scoped);
    drop(service);
    let reopened = FileService::open_standalone(&config).await.unwrap();
    let persisted = InvocationFiles::for_session(reopened, "owner".into(), None);
    assert_eq!(
        AttachmentReader::read(persisted.as_ref(), &scope, &ids)
            .await
            .unwrap(),
        local
    );
}

#[tokio::test]
async fn library_filters_by_worker_session_before_pagination() {
    use crate::execution_history::tests::{admit_turn_with_input, scope};
    use talos_types::FileListRequest;
    let home = tempfile::tempdir().unwrap();
    let mut config = talos_config::Config::default()
        .with_runtime_paths(talos_config::TalosPaths::from_home(home.path().to_owned()));
    config.apply_derived_paths();
    let files = FileService::open_standalone(&config).await.unwrap();
    let images = InvocationFiles::for_worker(files.clone());
    let actor = Actor::regular("user-1");
    let png = Attachment::new(
        AttachmentKind::Image,
        "file.png",
        "image/png",
        bytes::Bytes::from_static(b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR"),
    );
    let item = images
        .save("user-1", vec![png.clone(), png])
        .await
        .unwrap()
        .remove(0);
    let history = Arc::new(
        talos_agent_store::WorkerExecutionStore::open(&home.path().join("journal.sqlite"))
            .await
            .unwrap(),
    );
    let session = scope();
    admit_turn_with_input(
        &history,
        &session,
        1,
        16,
        true,
        talos_types::AgentUserContent::File {
            file_id: item.file_id.clone(),
        },
    )
    .await;
    files.set_history(history);
    let filter = FileListRequest {
        session_id: Some(session.session_id),
        limit: Some(1),
        ..Default::default()
    };
    let result = files.list(&actor, filter.clone()).await.unwrap();
    assert_eq!(result.data, vec![item]);
    assert!(result.next_cursor.is_none());
    assert!(files
        .list(&Actor::regular("other"), filter)
        .await
        .unwrap()
        .data
        .is_empty());
}
