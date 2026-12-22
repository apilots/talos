use super::*;
use talos_storage::Storage;

#[tokio::test]
async fn legacy_peer_file_is_invisible_and_preserved() {
    let source = TestFiles::new(|_| {}).await;
    let target = TestFiles::new(|_| {}).await;
    let actor = Actor::regular("file-owner");
    let file = source.upload(&actor, FileScope::Personal).await;
    let key = talos_agent_store::file::FileOwnerKey {
        owner_user_id: actor.user_id.clone(),
        file_id: file.file_id.clone(),
    };
    let record = source
        .store
        .get_file_for_owner(&key)
        .await
        .unwrap()
        .unwrap();
    let source_key = record.object_key;
    // Seed the shape persisted by deployed versions for a remote File reference.
    target.storage.execute(
        "INSERT INTO files (file_id, owner_user_id, storage_peer_id, original_filename, mime_type, size_bytes, status, metadata_json, created_at, updated_at) VALUES (?, ?, 'source-host', ?, ?, ?, 'ready', ?, ?, ?)",
        &[&file.file_id, &actor.user_id, &file.original_filename, &file.mime_type,
            &file.size_bytes.to_string(), &serde_json::to_string(&record.metadata).unwrap(),
            &file.created_at.to_string(), &file.updated_at.to_string()],
    ).await.unwrap();
    for tag in &file.tags {
        target
            .storage
            .execute(
                "INSERT INTO file_tags (file_id, tag) VALUES (?, ?)",
                &[&file.file_id, tag],
            )
            .await
            .unwrap();
    }
    // An unrelated local object with the same name must never be consulted.
    target
        .operator
        .write(&source_key, "target-owned-object")
        .await
        .unwrap();
    let request = FileReadRequest {
        file_id: file.file_id.clone(),
    };
    let service = &target.service;
    let local = target.upload(&actor, FileScope::Personal).await;
    target
        .storage
        .execute(
            "UPDATE files SET created_at = 9999999999 WHERE storage_peer_id IS NOT NULL",
            &[],
        )
        .await
        .unwrap();
    let page = service
        .list(
            &actor,
            FileListRequest {
                limit: Some(1),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    assert_eq!(page.data, [local]);
    assert!(page.next_cursor.is_none());
    assert!(service
        .read(&actor, request.clone())
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(service
        .read_content(&actor, request.clone(), u64::MAX)
        .await
        .is_err());
    assert!(service
        .read_preview_range(&actor, &file.file_id, 1..4)
        .await
        .is_err());
    assert!(AttachmentReader::read(
        service,
        &TurnFileScope {
            owner_user_id: actor.user_id.clone(),
            project_id: None
        },
        std::slice::from_ref(&file.file_id)
    )
    .await
    .is_err());
    assert!(service
        .update(
            &actor,
            FileUpdateRequest {
                file_id: file.file_id.clone(),
                tags: Some(vec!["changed".into()]),
                metadata: None
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert!(service
        .delete(
            &actor,
            FileDeleteRequest {
                file_id: file.file_id.clone()
            }
        )
        .await
        .unwrap_err()
        .is_code(ErrorCode::ResourceNotFound));
    assert_eq!(
        source.service.read(&actor, request).await.unwrap().file,
        file
    );
    assert_eq!(
        target
            .operator
            .read(&source_key)
            .await
            .unwrap()
            .to_bytes()
            .as_ref(),
        b"target-owned-object"
    );
    let project = target.project(&actor).await;
    target
        .storage
        .execute(
            "UPDATE files SET project_id = ? WHERE storage_peer_id IS NOT NULL",
            &[&project.project_id],
        )
        .await
        .unwrap();
    target
        .projects
        .retire_project(&actor.user_id, &project.project_id)
        .await
        .unwrap();
    let status: String = sqlx::query_scalar(
        "SELECT status FROM files WHERE file_id = ? AND storage_peer_id = 'source-host'",
    )
    .bind(&file.file_id)
    .fetch_one(target.storage.pool())
    .await
    .unwrap();
    assert_eq!(status, "ready");
}
