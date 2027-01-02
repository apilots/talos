use super::*;

pub(super) fn make_provider(home: &Path, log: &Path, journal: Store, script: &str) -> AcpProvider {
    make_provider_with(home, log, journal, script, &[], false)
}

pub(super) fn make_provider_with(
    home: &Path,
    log: &Path,
    journal: Store,
    script: &str,
    extra_args: &[&str],
    strict_files: bool,
) -> AcpProvider {
    configured_provider(home, log, journal, script, extra_args, strict_files, |_| {})
}

pub(super) fn configured_provider(
    home: &Path,
    log: &Path,
    journal: Store,
    script: &str,
    extra_args: &[&str],
    strict_files: bool,
    configure: impl FnOnce(&mut AcpProviderParams),
) -> AcpProvider {
    let create = if script == "agy.py" {
        AcpProvider::with_compatibility_negotiation
    } else {
        AcpProvider::new
    };
    let script = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../agent/provider-acp/tests/fixtures")
        .join(script);
    let mut args = vec![
        script.to_string_lossy().into_owned(),
        log.to_string_lossy().into_owned(),
    ];
    args.extend(extra_args.iter().map(|s| (*s).to_owned()));
    let mut params = AcpProviderParams {
        host: None,
        session_artifacts: false,
        provider_id: "fixture".into(),
        command: "python3".into(),
        args,
        env: BTreeMap::new(),
        state_root: home.join("native-bindings"),
        binding_store: Arc::new(SqliteAcpBindingStore(journal)),
        file_limits: Default::default(),
        save_file: if strict_files {
            Arc::new(|_, _, _| panic!("unexpected file save"))
        } else {
            Arc::new({
                let saved = home.join("saved");
                move |context, file, mime| {
                    assert_eq!(context.session_id, "session-1");
                    let path = saved.join(&file.filename);
                    Box::pin(async move {
                        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                        std::fs::File::create_new(&path).expect("save each artifact once");
                        std::fs::write(path, &file.bytes).unwrap();
                        Ok(talos_types::FileInfo {
                            file_id: format!("saved-{}", file.filename),
                            original_filename: file.filename,
                            scope: talos_types::FileScope::Personal,
                            mime_type: mime,
                            size_bytes: file.bytes.len() as u64,
                            tags: vec![],
                            metadata: Default::default(),
                            created_at: 1,
                            updated_at: 1,
                        })
                    })
                }
            })
        },
        attachment_reader: Arc::new(|_| panic!("unexpected file access")),
        memory_reader: Arc::new(talos_service::workspace::UserWorkspaceMemoryService::new()),
    };
    configure(&mut params);
    create(
        params,
        talos_agent_provider_acp::PermissionMapping::Modes(&[
            (UserPermissionMode::AskForApproval, "default"),
            (UserPermissionMode::ApproveForMe, "auto"),
        ]),
    )
    .unwrap()
    .with_terminal_stop_grace(Duration::ZERO)
}

pub(super) async fn wait_for_exit(fixture: &Fixture, count: usize) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while fixture
            .requests()
            .iter()
            .filter(|c| c["event"] == "stdin_eof")
            .count()
            < count
        {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("expected stdin EOF from at least {count} ACP processes"));
}
