use super::{FileByteStream, FileService};
use agent_protocol::managed_files::ArtifactSubmission;
use futures_util::stream;
use std::sync::Arc;
use talos_auth::Actor;
use talos_config::{
    FileStorageBackendConfig, FileStorageConfig, FsFileStorageConfig, S3FileStorageConfig,
};
use talos_error::ErrorCode;
use talos_storage::SqliteStorage;
use talos_store::{file::SqliteFileStore, SqliteExecutionStore};
use talos_types::{ArtifactListRequest, ArtifactPublishRequest, ArtifactTarget, FileReadRequest};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR";

fn body() -> FileByteStream {
    Box::pin(stream::iter([Ok(bytes::Bytes::from_static(PNG))]))
}

#[tokio::test]
async fn native_publication_replays_after_binding_replacement_and_restart() {
    let root = tempfile::tempdir().unwrap();
    let database = root.path().join("talos.db");
    let mut config = FileStorageConfig::default();
    // Optionally exercise the same transfer on an isolated loopback S3rver bucket.
    let backend = match std::env::var("TALOS_TEST_S3RVER_PORT") {
        Ok(port) => FileStorageBackendConfig::S3(S3FileStorageConfig {
            root: Some(uuid::Uuid::now_v7().to_string()),
            bucket: "artifacts".into(),
            region: Some("us-east-1".into()),
            endpoint: Some(format!("http://127.0.0.1:{}", port.parse::<u16>().unwrap())),
            access_key_id: Some("S3RVER".into()),
            secret_access_key: Some("S3RVER".into()),
        }),
        Err(_) => FileStorageBackendConfig::Fs(FsFileStorageConfig {
            root: root.path().join("files"),
        }),
    };
    config.backends.insert("local".into(), backend);
    config.limits.max_turn_file_bytes = 1;
    let actor = Actor::regular("owner");
    let request = ArtifactPublishRequest {
        target: ArtifactTarget::Acp {
            native_session_id: "native".into(),
            provider_id: Some("codex".into()),
        },
        client_request_id: "chart".into(),
        filename: "chart.png".into(),
        title: None,
        delivery_group: None,
    };
    let mut saved = None;
    for initial in [true, false] {
        let journal = Arc::new(SqliteExecutionStore::open(&database).await.unwrap());
        let storage = SqliteStorage::new(database.to_str().unwrap())
            .await
            .unwrap();
        if initial {
            let mut db = storage.pool().acquire().await.unwrap();
            // Only the currently registered child owns the reused native ID.
            for (id, parent) in [
                ("root", None),
                ("earlier", Some("root")),
                ("chat", Some("root")),
            ] {
                let binding = agent_protocol::AgentSessionContext::from_saved_ids(
                    talos_types::SessionKind::Primary,
                    talos_types::AgentProviderKind::Codex,
                    Some("system-agent".into()),
                    id.into(),
                    "default".into(),
                    "original".into(),
                );
                sqlx::query(
                    "INSERT INTO sessions(session_key,user_id,provider_kind,workspace_user_id,
                     settings,tree_root_session_id,binding_json,kind)
                     VALUES(?,'owner','codex','original','{}',?,?,'primary')",
                )
                .bind(id)
                .bind(parent)
                .bind(serde_json::to_string(&binding).unwrap())
                .execute(&mut *db)
                .await
                .unwrap();
            }
            sqlx::raw_sql(
                r#"INSERT INTO agents(agent_id,conversation_session_id,system)
                   VALUES('system-agent','root',1);
                   INSERT INTO child_tree_owners(root_id,account,provider_kind,user_id,workspace_id)
                   VALUES('root',NULL,'codex','original','default');
                   INSERT INTO child_sessions(session_id,root_id,agent_path,provider_kind,user_id,
                     workspace_id,parent_json,created_at,last_activity)
                   VALUES('chat','root','/root/chat','codex','original','default','{}',1,1);
                   INSERT INTO sessions(session_key,user_id,provider_kind,workspace_user_id,settings)
                   VALUES('worker','owner','codex','original','{}');
                   INSERT INTO swarm_private_roots(session_id,task_id,assignment_id)
                   VALUES('worker','task','worker');
                   INSERT INTO native_session_bindings(provider_id,provider_kind,workspace_id,
                     user_id,bound_agent_id,session_id,binding_json)
                   VALUES('codex','codex','default','original','','worker',
                     '{"session_id":"native","cwd":"/tmp"}'),
                     ('codex','codex','default','original','system-agent','earlier',
                     '{"session_id":"native","cwd":"/tmp","policy":{"kind":"primary","isolated_process":true}}'),
                     ('codex','codex','default','original','system-agent','chat',
                     '{"session_id":"native","cwd":"/tmp","policy":{"kind":"primary","isolated_process":true}}');"#,
            )
            .execute(&mut *db)
            .await
            .unwrap();
        } else {
            sqlx::query(r#"UPDATE native_session_bindings SET binding_json='{"session_id":"resumed","cwd":"/tmp"}'"#).execute(storage.pool()).await.unwrap();
        }
        let files = FileService::new(
            Arc::new(SqliteFileStore::new(&storage)),
            super::storage::build_file_operators(&config).unwrap(),
            config.clone(),
            root.path().join("uploads"),
        )
        .unwrap();
        files.set_history(journal.clone());
        files.reconcile_incomplete().await.unwrap();
        let caller = "user:owner".to_string();
        let destination = journal
            .artifact_destination(&caller, &request)
            .await
            .unwrap();
        let response = files
            .publish_artifact(
                &actor,
                ArtifactSubmission {
                    caller,
                    destination,
                    request: request.clone(),
                },
                body(),
            )
            .await
            .unwrap();
        let content = files
            .read_content(
                &actor,
                FileReadRequest {
                    file_id: response.file_id.clone(),
                },
                config.limits.max_upload_bytes,
            )
            .await
            .unwrap();
        assert_eq!(content.bytes.as_ref(), PNG);
        assert_eq!(response.session_id, "chat");
        assert_eq!(
            files.session_files(Some("chat")).await.unwrap().unwrap(),
            [response.file_id.clone()].into()
        );
        assert!(files
            .session_files(Some("root"))
            .await
            .unwrap()
            .unwrap()
            .is_empty());
        let listing = files
            .list_artifacts(&actor, Default::default())
            .await
            .unwrap();
        assert_eq!(listing.data.len(), 1);
        let origin = &listing.data[0].origin;
        assert_eq!(origin.session_id.as_deref(), Some("chat"));
        assert_eq!(origin.agent_id.as_deref(), Some("system-agent"));
        if let Some(previous) = &saved {
            assert_eq!(&response, previous);
            assert!(journal
                .session_artifact_files("chat")
                .await
                .unwrap()
                .contains(&response.file_id));
            // Simulate a retained publication whose origin tree is now private.
            sqlx::query(
                "INSERT INTO swarm_private_roots(session_id,task_id,assignment_id)
                 VALUES('root','task','other')",
            )
            .execute(storage.pool())
            .await
            .unwrap();
            for id in ["worker", "chat"] {
                let direct = ArtifactPublishRequest {
                    target: ArtifactTarget::Talos {
                        session_id: id.into(),
                    },
                    client_request_id: "direct".into(),
                    ..request.clone()
                };
                assert!(journal
                    .artifact_destination("server:local", &direct)
                    .await
                    .unwrap_err()
                    .is_code(ErrorCode::ResourceNotFound));
                let filter = ArtifactListRequest {
                    session_id: Some(id.into()),
                    ..Default::default()
                };
                assert!(journal
                    .artifact_page("owner", &filter)
                    .await
                    .unwrap_err()
                    .is_code(ErrorCode::ResourceNotFound));
            }
            assert!(journal
                .artifact_destination("user:owner", &request)
                .await
                .unwrap_err()
                .is_code(ErrorCode::ResourceNotFound));
            assert!(journal
                .session_artifact_files("chat")
                .await
                .unwrap()
                .is_empty());
            let catalog = files
                .list_artifacts(&actor, Default::default())
                .await
                .unwrap();
            let origin = &catalog.data[0].origin;
            assert!(origin.session_id.is_none());
            assert!(origin.generation.is_none());
            assert!(origin.agent_id.is_none());
        }
        saved = Some(response);
    }
}
