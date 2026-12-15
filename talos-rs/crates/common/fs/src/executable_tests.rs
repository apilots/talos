use super::*;

#[test]
fn windows_lookup_respects_path_and_pathext_order_and_explicit_extensions() {
    let first = tempfile::tempdir().unwrap();
    let second = tempfile::tempdir().unwrap();
    let path = std::env::join_paths([first.path(), second.path()]).unwrap();
    let command = Path::new("codex-acp");
    let shim = first.path().join("codex-acp.CMD");
    let binary = second.path().join("codex-acp.EXE");
    let custom = first.path().join("codex-acp.TEST");
    std::fs::write(first.path().join(command), "").unwrap();
    std::fs::create_dir(first.path().join("codex-acp.BAT")).unwrap();
    assert_eq!(windows_executable(&path, command, None), None);
    for file in [&shim, &binary, &custom] {
        std::fs::write(file, "").unwrap();
    }
    assert_eq!(windows_executable(&path, command, None), Some(shim.clone()));
    assert_eq!(
        windows_executable(&path, command, Some(".EXE")),
        Some(binary)
    );
    assert_eq!(
        windows_executable(&path, command, Some(".TEST;.CMD")),
        Some(custom)
    );
    assert_eq!(
        windows_executable(&path, Path::new("codex-acp.CMD"), Some(".EXE")),
        Some(shim)
    );
}

#[test]
fn windows_lookup_tries_the_exact_dotted_name_before_appending_extensions() {
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().as_os_str();
    let command = Path::new("my.tool");
    let shim = directory.path().join("my.tool.cmd");
    std::fs::write(&shim, "").unwrap();
    assert_eq!(windows_executable(path, command, Some(".cmd")), Some(shim));
    let exact = directory.path().join(command);
    std::fs::write(&exact, "").unwrap();
    assert_eq!(windows_executable(path, command, Some(".cmd")), Some(exact));
}

#[test]
fn windows_lookup_honors_child_path_and_pathext_case_insensitively() {
    let directory = tempfile::tempdir().unwrap();
    let command = Path::new("custom-adapter");
    let shim = directory.path().join("custom-adapter.cmd");
    std::fs::write(&shim, "").unwrap();
    let mut env = BTreeMap::from([
        ("Path".into(), directory.path().to_str().unwrap().into()),
        ("PathExt".into(), ".exe;.cmd".into()),
    ]);
    assert_eq!(windows_executable_in_env(command, &env), Some(shim));
    env.insert("PathExt".into(), ".exe".into());
    assert_eq!(windows_executable_in_env(command, &env), None);
}

#[cfg(unix)]
#[test]
fn adapter_detection_requires_an_executable_file() {
    use std::os::unix::fs::PermissionsExt;
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().as_os_str();
    let command = Path::new("test-adapter");
    let file = directory.path().join(command);
    assert_eq!(executable(path, command), None);
    std::fs::write(&file, "").unwrap();
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert_eq!(executable(path, command), None);
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(executable(path, command), Some(file));
}
