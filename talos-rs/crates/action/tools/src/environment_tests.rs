use super::*;

#[cfg(unix)]
#[test]
fn merges_in_precedence_order_and_deduplicates_exact_entries() {
    let environment = ToolEnvironment::assemble(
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
    let environment = ToolEnvironment::assemble(&directories, None, None).search_path(&[]);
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
    let executable = root.path().join("tool-fixture");
    use std::os::unix::fs::PermissionsExt;
    fs::write(&executable, "#!/bin/sh\nexit 42\n").unwrap();
    fs::set_permissions(&executable, fs::Permissions::from_mode(0o700)).unwrap();
    let environment =
        ToolEnvironment::assemble(&[], None, Some(OsStr::new(":.:relative"))).search_path(&[]);
    assert_eq!(environment.resolve("sh"), None);
    let status = std::process::Command::new("/bin/sh")
        .current_dir(root.path())
        .env_clear()
        .env("PATH", environment.as_str())
        .args(["-c", "command -v tool-fixture >/dev/null && exit 42; command -v ls >/dev/null && exit 43; exit 0"])
        .status()
        .unwrap();
    assert!(status.success());
}

#[cfg(unix)]
#[test]
fn discovered_exports_reach_tool_children_and_configured_path_keeps_precedence() {
    let env = ToolEnvironment::from_discovery(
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
    let path = env.search_path(&[]);
    let environment = crate::runtimes::process_environment(&path).unwrap();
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
    let env = ToolEnvironment::from_discovery(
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
    context.bind_tool_environment(Arc::new(env));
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

#[test]
fn oversized_discovered_export_does_not_hide_valid_exports() {
    let env = ToolEnvironment::from_discovery(
        &[],
        BTreeMap::from([
            (
                "LARGE_EXPORT".into(),
                "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES + 1),
            ),
            ("JAVA_HOME".into(), "/fixture/java".into()),
        ]),
        Some(OsStr::new("/usr/bin:/bin")),
    );
    let mut environment = BTreeMap::new();
    env.search_path(&[])
        .apply_environment(&mut environment)
        .unwrap();
    assert_eq!(environment.get("LARGE_EXPORT"), None);
    assert_eq!(
        environment.get("JAVA_HOME").map(String::as_str),
        Some("/fixture/java")
    );
}

#[test]
fn oversized_inherited_export_does_not_block_tool_environment() {
    let env = ToolEnvironment::assemble(&[], None, Some(OsStr::new("/usr/bin:/bin")));
    let mut environment = BTreeMap::from([
        (
            "LARGE_EXPORT".into(),
            "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES + 1),
        ),
        ("GOPROXY".into(), "https://proxy.invalid".into()),
    ]);
    env.search_path(&[])
        .apply_environment(&mut environment)
        .unwrap();
    assert_eq!(environment.get("LARGE_EXPORT"), None);
    assert_eq!(
        environment.get("GOPROXY").map(String::as_str),
        Some("https://proxy.invalid")
    );
}

#[test]
fn merged_export_budget_preserves_required_environment_and_later_injections() {
    let env = ToolEnvironment::from_discovery(
        &[],
        (0..200)
            .map(|i| (format!("DISCOVERED_{i:03}"), "value".into()))
            .collect(),
        Some(OsStr::new("/usr/bin:/bin")),
    );
    let mut environment: BTreeMap<_, _> = (0..200)
        .map(|i| (format!("INHERITED_{i:03}"), "value".into()))
        .collect();
    environment.insert("HOME".into(), "/fixture/home".into());
    environment.insert("TMPDIR".into(), "/fixture/tmp".into());
    environment.insert("TERM".into(), "xterm-256color".into());
    environment.insert("xcrun_nocache".into(), "1".into());
    env.search_path(&[])
        .apply_environment(&mut environment)
        .unwrap();
    assert_eq!(
        environment.get("TMPDIR").map(String::as_str),
        Some("/fixture/tmp")
    );
    assert_eq!(
        environment.get("TERM").map(String::as_str),
        Some("xterm-256color")
    );
    assert_eq!(
        environment.get("xcrun_nocache").map(String::as_str),
        Some("1")
    );
    environment.insert("TMPDIR".into(), "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES));
    environment.insert("TALOS_HOME".into(), "h".repeat(MAX_ENVIRONMENT_VALUE_BYTES));
    environment.insert("TALOS_GATEWAY_URL".into(), "https://127.0.0.1:65535".into());
    environment.insert("TALOS_SYSTEM_TOKEN".into(), "s".repeat(128));
    environment.insert("xcrun_nocache".into(), "1".into());
    environment.insert("TERM".into(), "xterm-256color".into());
    assert!(environment.len() <= MAX_ENVIRONMENT_ENTRIES);
    assert_eq!(
        environment.get("HOME").map(String::as_str),
        Some("/fixture/home")
    );
    assert_eq!(
        environment.get("PATH").map(String::as_str),
        Some("/usr/bin:/bin")
    );
}

#[test]
fn merged_export_bytes_leave_room_for_sandbox_injections() {
    let env = ToolEnvironment::assemble(&[], None, Some(OsStr::new("/usr/bin:/bin")));
    let mut environment = (0..12)
        .map(|i| {
            (
                format!("EXPORT_{i:03}"),
                "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES),
            )
        })
        .collect();
    env.search_path(&[])
        .apply_environment(&mut environment)
        .unwrap();
    environment.insert("TMPDIR".into(), "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES));
    environment.insert("TALOS_HOME".into(), "h".repeat(MAX_ENVIRONMENT_VALUE_BYTES));
    environment.insert("TALOS_GATEWAY_URL".into(), "https://127.0.0.1:65535".into());
    environment.insert("TALOS_SYSTEM_TOKEN".into(), "s".repeat(128));
    environment.insert("xcrun_nocache".into(), "1".into());
    environment.insert("TERM".into(), "xterm-256color".into());
    assert!(
        environment
            .iter()
            .map(|(key, value)| key.len() + value.len())
            .sum::<usize>()
            <= MAX_ENVIRONMENT_BYTES
    );
}

#[test]
fn oversized_required_export_fails_without_discarding_it() {
    let env = ToolEnvironment::assemble(&[], None, Some(OsStr::new("/usr/bin:/bin")));
    let mut environment =
        BTreeMap::from([("HOME".into(), "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES + 1))]);
    let error = env
        .search_path(&[])
        .apply_environment(&mut environment)
        .unwrap_err();
    assert_eq!(
        error.error_code(),
        talos_error::ErrorCode::ToolExecutionFailed
    );
    assert!(environment.contains_key("HOME"));
}

#[test]
fn required_exports_keep_priority_when_replaceable_exports_exhaust_the_budget() {
    let mut environment = [
        "PATH",
        "HOME",
        "SHELL",
        "USER",
        "LOGNAME",
        "TMPDIR",
        "TERM",
        "xcrun_nocache",
    ]
    .into_iter()
    .map(|name| (name.into(), "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES)))
    .collect();
    limit_environment(&mut environment).unwrap();
    for name in ["PATH", "HOME", "SHELL", "USER", "LOGNAME"] {
        assert_eq!(
            environment.get(name).map(String::len),
            Some(MAX_ENVIRONMENT_VALUE_BYTES)
        );
    }
    assert!(!environment.contains_key("xcrun_nocache"));
}

#[test]
fn oversized_replaceable_exports_do_not_block_tool_environment() {
    let env = ToolEnvironment::assemble(&[], None, Some(OsStr::new("/usr/bin:/bin")));
    let mut environment: BTreeMap<_, _> = ["TMPDIR", "TERM", "xcrun_nocache"]
        .into_iter()
        .map(|name| (name.into(), "x".repeat(MAX_ENVIRONMENT_VALUE_BYTES + 1)))
        .collect();
    environment.insert("JAVA_HOME".into(), "/fixture/java".into());
    env.search_path(&[])
        .apply_environment(&mut environment)
        .unwrap();
    assert_eq!(
        environment,
        BTreeMap::from([
            ("PATH".into(), "/usr/bin:/bin".into()),
            ("JAVA_HOME".into(), "/fixture/java".into()),
        ])
    );
}

#[cfg(unix)]
#[test]
fn provider_path_keeps_shell_bins_and_excludes_workspace_aliases() {
    let root = tempfile::tempdir().unwrap();
    let workspace = root.path().join("workspace");
    let bin = root.path().join("bin");
    let alias = root.path().join("alias");
    fs::create_dir(&workspace).unwrap();
    fs::create_dir(&bin).unwrap();
    std::os::unix::fs::symlink(&workspace, &alias).unwrap();
    let discovered = env::join_paths([&workspace, &alias, &bin]).unwrap();
    let account = ToolEnvironment::from_discovery(
        &[],
        BTreeMap::from([("PATH".into(), discovered.into_string().unwrap())]),
        Some(OsStr::new("/usr/bin:/bin")),
    );
    assert_eq!(
        account.executable_path(&[&workspace]),
        format!("{}:/usr/bin:/bin", bin.display())
    );
}
