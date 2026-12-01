use super::*;

#[cfg(unix)]
#[test]
fn merges_in_precedence_order_and_deduplicates_exact_entries() {
    let environment = WorkerToolEnvironment::assemble(
        &["/configured".into(), "/shared".into(), "/bad:entry".into()],
        Some(OsStr::new("/shared::relative:/discovered:/shared/")),
        Some(OsStr::new("/inherited:/discovered:.:/shared")),
    );
    assert_eq!(
        environment.search_path(&[]).as_str(),
        "/configured:/shared:/discovered:/shared/:/inherited"
    );
}

#[cfg(unix)]
#[test]
fn skips_broken_and_non_executable_candidates_and_disallows_relative_programs() {
    use std::os::unix::fs::{symlink, PermissionsExt};

    let root = tempfile::tempdir().unwrap();
    let directories: Vec<_> = ["first", "second", "third"]
        .map(|name| {
            let path = root.path().join(name);
            fs::create_dir(&path).unwrap();
            path
        })
        .to_vec();
    symlink("missing", directories[0].join("tool")).unwrap();
    fs::write(directories[1].join("tool"), "not executable").unwrap();
    let executable = directories[2].join("tool");
    fs::write(&executable, "#!/bin/sh\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let environment = WorkerToolEnvironment::assemble(&directories, None, None).search_path(&[]);
    assert_eq!(environment.resolve("tool"), Some(executable.clone()));
    assert_eq!(
        environment.resolve(executable.to_str().unwrap()),
        Some(executable)
    );
    assert_eq!(environment.resolve("./tool"), None);
    assert_eq!(environment.resolve("bin/tool"), None);
    // The candidate is owned by this account. The other execute bit cannot
    // authorize it; root is the exception.
    // SAFETY: geteuid has no preconditions.
    if unsafe { libc::geteuid() } != 0 {
        fs::set_permissions(
            directories[1].join("tool"),
            fs::Permissions::from_mode(0o001),
        )
        .unwrap();
        assert_eq!(
            environment.resolve("tool"),
            Some(directories[2].join("tool"))
        );
    }
    fs::set_permissions(
        directories[1].join("tool"),
        fs::Permissions::from_mode(0o600),
    )
    .unwrap();
    assert_eq!(
        environment.resolve(directories[1].join("tool").to_str().unwrap()),
        None
    );
}

#[cfg(unix)]
#[test]
fn no_usable_paths_never_searches_the_working_directory_or_default_paths() {
    let root = tempfile::tempdir().unwrap();
    let executable = root.path().join("worker-fixture");
    use std::os::unix::fs::PermissionsExt;
    fs::write(&executable, "#!/bin/sh\nexit 42\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let environment = WorkerToolEnvironment::assemble(&[], None, Some(OsStr::new(":.:relative")))
        .search_path(&[]);
    assert_eq!(environment.resolve("sh"), None);
    let status = std::process::Command::new("/bin/sh")
        .current_dir(root.path())
        .env_clear()
        .env("PATH", environment.as_str())
        .args(["-c", "command -v worker-fixture >/dev/null && exit 42; command -v ls >/dev/null && exit 43; exit 0"])
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(unix)]
#[test]
fn discovered_exports_reach_tool_children_and_configured_path_keeps_precedence() {
    let worker = WorkerToolEnvironment::from_discovery(
        &["/configured".into()],
        BTreeMap::from([
            ("PATH".into(), "/discovered".into()),
            ("JAVA_HOME".into(), "/fixture/java".into()),
            ("GOPROXY".into(), "https://proxy.invalid".into()),
            ("CLIENT_SECRET".into(), "private".into()),
            ("TALOS_HOME".into(), "/fixture/host-state".into()),
            ("ZDOTDIR".into(), "/fixture/profile".into()),
        ]),
        Some(OsStr::new("/inherited")),
    );
    let path = worker.search_path(&[]);
    let environment = crate::runtimes::process_environment(&path);
    let output = std::process::Command::new("/bin/sh")
        .env_clear()
        .envs(environment)
        .args([
            "-c",
            "printf '%s\n' \"$JAVA_HOME\" \"$GOPROXY\" \"$PATH\" \"${CLIENT_SECRET-unset}\" \"${TALOS_HOME-unset}\" \"${ZDOTDIR-unset}\"",
        ])
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8(output.stdout).unwrap(),
        "/fixture/java\nhttps://proxy.invalid\n/configured:/discovered:/inherited\nunset\nunset\nunset\n"
    );
}

#[cfg(unix)]
#[tokio::test]
async fn structured_grep_ignores_personal_ripgrep_configuration() {
    let root = tempfile::tempdir().unwrap();
    let config = root.path().join("ripgrep.conf");
    fs::write(&config, "--ignore-case\n").unwrap();
    fs::write(root.path().join("sample.txt"), "HELLO\n").unwrap();
    let worker = WorkerToolEnvironment::from_discovery(
        &[],
        BTreeMap::from([(
            "RIPGREP_CONFIG_PATH".into(),
            config.to_str().unwrap().into(),
        )]),
        env::var_os("PATH").as_deref(),
    );
    let mut context = crate::test_support::full_access_process_context(
        crate::ToolContext::new("grep-config", "user").with_project_root(root.path()),
    );
    context.bind_worker_environment(Arc::new(worker));
    let mut request: crate::runtimes::fs_search::GrepFilesRequest = serde_json::from_value(
        serde_json::json!({"pattern": "hello", "glob": "*.txt", "output_mode": "content"}),
    )
    .unwrap();
    let sensitive = crate::runtimes::fs_search::run(&request, &context)
        .await
        .unwrap();
    request.case_insensitive = true;
    let insensitive = crate::runtimes::fs_search::run(&request, &context)
        .await
        .unwrap();
    assert_eq!((sensitive.total_matches, insensitive.total_matches), (0, 1));
}
