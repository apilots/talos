use super::*;
use bytes::Bytes;
use futures_util::{stream, StreamExt};
use std::io::{BufRead, Write};
use std::process::Stdio;
use talos_store::file::{DatabaseFileStore, FileStore};
use tokio::io::{AsyncBufReadExt, BufReader};

/// The child writes two uploads. The parent lets one finish and kills the other.
#[tokio::test]
async fn personal_startup_preserves_live_upload_and_recovers_interrupted_upload() {
    const CHILD_HOME: &str = "TALOS_TEST_UPLOADER_HOME";
    let directory = tempfile::tempdir().unwrap();
    let child_home = std::env::var_os(CHILD_HOME);
    let home = child_home
        .as_deref()
        .map(Path::new)
        .unwrap_or(directory.path());
    let mut config = Config::default().with_runtime_paths(TalosPaths::from_home(home.into()));
    config.worker.agent.kernel.workspace_dir = home.to_string_lossy().into();
    config.storage.connection_string = home.join("product.sqlite").to_string_lossy().into();
    config.storage.files.backends.insert(
        "local".into(),
        talos_config::FileStorageBackendConfig::Fs(talos_config::FsFileStorageConfig {
            root: home.join("objects"),
        }),
    );
    config.worker.llm.anthropic.models = vec![provider_model(&config.worker.llm.model)];
    let migrations = test_migrations_dir();
    let open = || build_application_runtime_with_migration_dir(config.clone(), &migrations);
    if child_home.is_some() {
        let runtime = open().await.unwrap();
        for name in ["complete.png", "interrupted.png"] {
            let body = stream::iter([
                Ok(Bytes::from_static(b"\x89PNG\r\n\x1a\n")),
                Ok(Bytes::from_static(b" file")),
            ])
            .chain(stream::once(async {
                println!("UPLOAD_WRITTEN");
                std::io::stdout().flush().unwrap();
                assert!(std::io::stdin().lock().lines().next().unwrap().is_ok());
                Ok(Bytes::from_static(b" body"))
            }));
            runtime
                .service
                .files
                .upload(
                    &talos_service::Actor::auth_disabled(),
                    talos_types::FileUploadRequest {
                        filename: name.into(),
                        scope: talos_types::FileScope::Personal,
                        tags: vec![],
                        metadata: Default::default(),
                    },
                    Box::pin(body),
                )
                .await
                .unwrap();
        }
        return;
    }

    let mut writer = tokio::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "personal_startup_preserves_live_upload_and_recovers_interrupted_upload",
            "--nocapture",
        ])
        .env(CHILD_HOME, home)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut output = BufReader::new(writer.stdout.take().unwrap()).lines();
    let storage = super::super::application_storage::connect_application_storage(&config)
        .await
        .unwrap();
    let store = DatabaseFileStore::new(&storage);
    let mut partial_upload = async |name: &str| {
        tokio::time::timeout(Duration::from_secs(30), async {
            while !output
                .next_line()
                .await
                .unwrap()
                .expect("uploader exited")
                .contains("UPLOAD_WRITTEN")
            {}
        })
        .await
        .unwrap();
        let records = store.list_incomplete_files(None, 10).await.unwrap();
        let [record] = records.as_slice() else {
            panic!("expected one upload")
        };
        assert_eq!(record.original_filename, name);
        let path = home
            .join("objects")
            .join(record.local_location().unwrap().1);
        assert!(fs::read(&path).unwrap().starts_with(b"\x89PNG\r\n\x1a\n"));
        path
    };
    let completed = partial_upload("complete.png").await;
    let _peer = open().await.unwrap();
    use tokio::io::AsyncWriteExt;
    writer
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"\n")
        .await
        .unwrap();
    let unfinished = partial_upload("interrupted.png").await;
    assert_eq!(
        fs::read(&completed).unwrap(),
        b"\x89PNG\r\n\x1a\n file body"
    );
    writer.kill().await.unwrap();
    let _restart = open().await.unwrap();
    assert!(store
        .list_incomplete_files(None, 10)
        .await
        .unwrap()
        .is_empty());
    assert!(!unfinished.exists());
    assert_eq!(fs::read(completed).unwrap(), b"\x89PNG\r\n\x1a\n file body");
}
